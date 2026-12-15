use std::path::{Path, PathBuf};

use bytes::Bytes;
use futures_util::stream;
use laravel::{http::Sender, storage::Disk};
use tokio::{fs::File, io::AsyncWriteExt, sync::mpsc};

use crate::{
    ZipStreamAdapterError as Error, sanitize_entry_name,
    sources::{check_roots, reject_network_or_device_path, require_storage_context},
};

pub(crate) enum Destination {
    Local(PathBuf),
    Storage(Disk, String),
    Response(Sender),
}

impl Destination {
    pub(crate) async fn open(self, roots: &[PathBuf]) -> Result<(Sink, Option<DiskWrite>), Error> {
        match self {
            Self::Response(sender) => Ok((Sink::Response(sender), None)),
            Self::Local(path) => Ok((Sink::Local(LocalWrite::open(path, roots.to_vec()).await?), None)),
            Self::Storage(disk, path) => {
                require_storage_context()?;
                let (send, receive) = mpsc::channel(1);
                Ok((Sink::Storage(send), Some(DiskWrite { disk, path, receive })))
            }
        }
    }
}

pub(crate) enum Sink {
    Local(LocalWrite),
    Storage(mpsc::Sender<Bytes>),
    Response(Sender),
}

impl Sink {
    pub(crate) async fn write(&mut self, bytes: Bytes) -> Result<(), Error> {
        match self {
            Self::Local(local) => local.file.write_all(&bytes).await.map_err(|_| Error::NotWritable),
            Self::Storage(sender) => sender.send(bytes).await.map_err(|_| Error::NotWritable),
            Self::Response(sender) => sender
                .send(bytes)
                .await
                .map_err(|_| std::io::Error::from(std::io::ErrorKind::BrokenPipe).into()),
        }
    }

    pub(crate) async fn finish(self) -> Result<(), Error> {
        match self {
            Self::Local(local) => local.finish().await,
            Self::Response(_) | Self::Storage(_) => Ok(()),
        }
    }
}

pub(crate) struct DiskWrite {
    disk: Disk,
    path: String,
    receive: mpsc::Receiver<Bytes>,
}

impl DiskWrite {
    pub(crate) async fn run(output: Option<Self>) -> Result<(), Error> {
        if let Some(Self { disk, path, receive }) = output {
            require_storage_context()?;
            let chunks = stream::unfold(receive, |mut receive| async {
                receive.recv().await.map(|bytes| (Ok::<_, Error>(bytes), receive))
            });
            disk.write_stream(&path, chunks)
                .await
                .map_err(|_| Error::Storage("archive write failed".into()))?;
        }
        Ok(())
    }
}

pub(crate) struct LocalWrite {
    file: File,
    staging: StagingFile,
}

pub(crate) fn local_target(path: &Path, roots: &[PathBuf]) -> Result<(PathBuf, std::fs::Metadata), Error> {
    reject_network_or_device_path(&path.to_string_lossy())?;
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or(Error::NotWritable)?;
    validate_output_name(name)?;
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let parent = parent.canonicalize().map_err(|_| Error::NotWritable)?;
    let metadata = parent.metadata().map_err(|_| Error::NotWritable)?;
    if !metadata.is_dir() {
        return Err(Error::NotWritable);
    }
    check_roots(&parent, roots)?;
    let path = parent.join(name);
    if let Ok(existing) = path.canonicalize() {
        check_roots(&existing, roots)?;
    }
    Ok((path, metadata))
}

const STAGING_PREFIX: &str = ".laravel-rust-zipstream-staging-";

pub(crate) fn validate_output_name(name: &str) -> Result<(), Error> {
    if name.contains(['/', '\\'])
        || name.starts_with(STAGING_PREFIX)
        || sanitize_entry_name(name, false).is_err()
    {
        return Err(Error::NotWritable);
    }
    Ok(())
}

impl LocalWrite {
    async fn open(path: PathBuf, roots: Vec<PathBuf>) -> Result<Self, Error> {
        tokio::task::spawn_blocking(move || {
            let (file, staging) = StagingFile::open(&path, &roots)?;
            Ok(Self {
                file: File::from_std(file),
                staging,
            })
        })
        .await
        .map_err(|_| Error::NotWritable)?
    }

    async fn finish(mut self) -> Result<(), Error> {
        self.file.flush().await.map_err(|_| Error::NotWritable)?;
        self.file.sync_data().await.map_err(|_| Error::NotWritable)?;
        tokio::task::spawn_blocking(move || self.staging.publish(self.file))
            .await
            .map_err(|_| Error::NotWritable)?
    }
}

#[cfg(unix)]
struct StagingFile {
    directory: std::fs::File,
    temp_name: String,
    file_name: std::ffi::OsString,
    published: bool,
}

#[cfg(unix)]
impl StagingFile {
    fn open(path: &Path, roots: &[PathBuf]) -> Result<(std::fs::File, Self), Error> {
        use rustix::fs::{Mode, OFlags, openat};
        use std::{
            os::unix::fs::MetadataExt,
            sync::atomic::{AtomicU64, Ordering},
        };

        static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);
        let (target, validated) = local_target(path, roots)?;
        let parent = target.parent().ok_or(Error::NotWritable)?;
        let directory =
            std::fs::File::from(crate::sources::open_directory(parent).map_err(|_| Error::NotWritable)?);
        let opened = directory.metadata().map_err(|_| Error::NotWritable)?;
        if opened.dev() != validated.dev() || opened.ino() != validated.ino() {
            return Err(Error::PathOutsideAllowedRoots);
        }
        let file_name = target.file_name().ok_or(Error::NotWritable)?.to_owned();
        let flags = OFlags::RDWR | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        for _ in 0..128 {
            let suffix = NEXT_TEMP.fetch_add(1, Ordering::Relaxed);
            let temp_name = format!("{STAGING_PREFIX}{}-{suffix}.tmp", std::process::id());
            if file_name == temp_name.as_str() {
                continue;
            }
            match openat(&directory, temp_name.as_str(), flags, Mode::from_raw_mode(0o600)) {
                Ok(file) => {
                    return Ok((
                        file.into(),
                        Self {
                            directory,
                            temp_name,
                            file_name,
                            published: false,
                        },
                    ));
                }
                Err(rustix::io::Errno::EXIST) => {}
                Err(_) => return Err(Error::NotWritable),
            }
        }
        Err(Error::NotWritable)
    }

    fn publish(mut self, _file: File) -> Result<(), Error> {
        rustix::fs::renameat(
            &self.directory,
            self.temp_name.as_str(),
            &self.directory,
            &self.file_name,
        )
        .map_err(|_| Error::NotWritable)?;
        self.published = true;
        Ok(())
    }
}

#[cfg(unix)]
impl Drop for StagingFile {
    fn drop(&mut self) {
        if !self.published {
            let _ = rustix::fs::unlinkat(
                &self.directory,
                self.temp_name.as_str(),
                rustix::fs::AtFlags::empty(),
            );
        }
    }
}

#[cfg(not(unix))]
struct StagingFile {
    temp: tempfile::TempPath,
    path: PathBuf,
    target: PathBuf,
    roots: Vec<PathBuf>,
}

#[cfg(not(unix))]
impl StagingFile {
    fn open(path: &Path, roots: &[PathBuf]) -> Result<(std::fs::File, Self), Error> {
        let (target, _) = local_target(path, roots)?;
        let dir = target.parent().ok_or(Error::NotWritable)?;
        let (file, temp) = tempfile::NamedTempFile::new_in(dir)
            .map_err(|_| Error::NotWritable)?
            .into_parts();
        Ok((
            file,
            Self {
                temp,
                path: path.into(),
                target,
                roots: roots.to_vec(),
            },
        ))
    }

    fn publish(self, file: File) -> Result<(), Error> {
        let (target, _) = local_target(&self.path, &self.roots)?;
        if target != self.target {
            return Err(Error::PathOutsideAllowedRoots);
        }
        drop(file);
        self.temp.persist(target).map_err(|_| Error::NotWritable)
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    #[tokio::test]
    async fn publish_stays_anchored_when_original_path_is_swapped() -> Result<(), Box<dyn std::error::Error>>
    {
        let root = tempfile::tempdir()?;
        let original = root.path().join("original");
        let moved = root.path().join("moved");
        let outside = tempfile::tempdir()?;
        std::fs::create_dir(&original)?;
        let mut output = LocalWrite::open(original.join("archive.zip"), vec![root.path().into()]).await?;
        output.file.write_all(b"archive").await?;
        std::fs::rename(&original, &moved)?;
        symlink(outside.path(), &original)?;
        output.finish().await?;
        assert_eq!(std::fs::read(moved.join("archive.zip"))?, b"archive");
        assert_eq!(std::fs::read_dir(outside.path())?.count(), 0);
        Ok(())
    }

    #[tokio::test]
    async fn drop_removes_staging_file_from_the_open_directory() -> Result<(), Box<dyn std::error::Error>> {
        let root = tempfile::tempdir()?;
        let original = root.path().join("original");
        let moved = root.path().join("moved");
        std::fs::create_dir(&original)?;
        let output = LocalWrite::open(original.join("archive.zip"), vec![root.path().into()]).await?;
        std::fs::rename(&original, &moved)?;
        std::fs::create_dir(&original)?;
        assert_eq!(std::fs::read_dir(&moved)?.count(), 1);
        drop(output);
        assert_eq!(std::fs::read_dir(&moved)?.count(), 0);
        assert_eq!(std::fs::read_dir(&original)?.count(), 0);
        Ok(())
    }

    #[tokio::test]
    async fn rejects_reserved_staging_prefix_and_isolates_concurrent_writers()
    -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        let reserved = dir
            .path()
            .join(format!("{STAGING_PREFIX}{}-0.tmp", std::process::id()));
        assert!(matches!(
            local_target(&reserved, &[dir.path().into()]),
            Err(Error::NotWritable)
        ));

        let (mut first, mut second) = tokio::try_join!(
            LocalWrite::open(dir.path().join("first.zip"), vec![dir.path().into()]),
            LocalWrite::open(dir.path().join("second.zip"), vec![dir.path().into()]),
        )?;
        first.file.write_all(b"archive-one").await?;
        second.file.write_all(b"archive-two").await?;
        tokio::try_join!(first.finish(), second.finish())?;
        assert_eq!(std::fs::read(dir.path().join("first.zip"))?, b"archive-one");
        assert_eq!(std::fs::read(dir.path().join("second.zip"))?, b"archive-two");
        Ok(())
    }
}
