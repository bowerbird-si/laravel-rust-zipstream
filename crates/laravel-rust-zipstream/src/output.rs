use std::path::{Path, PathBuf};

use bytes::Bytes;
use futures_util::stream;
use laravel::{http::Sender, storage::Disk};
use tokio::{fs::File, io::AsyncWriteExt, sync::mpsc};

use crate::{ZipStreamAdapterError as Error, sources::check_roots};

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
    temp: tempfile::TempPath,
    path: PathBuf,
    roots: Vec<PathBuf>,
}

pub(crate) fn local_target(path: &Path, roots: &[PathBuf]) -> Result<PathBuf, Error> {
    let name = path.file_name().ok_or(Error::NotWritable)?;
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let parent = parent.canonicalize().map_err(|_| Error::NotWritable)?;
    check_roots(&parent, roots)?;
    let path = parent.join(name);
    if let Ok(existing) = path.canonicalize() {
        check_roots(&existing, roots)?;
    }
    Ok(path)
}

impl LocalWrite {
    async fn open(path: PathBuf, roots: Vec<PathBuf>) -> Result<Self, Error> {
        tokio::task::spawn_blocking(move || {
            let path = local_target(&path, &roots)?;
            let dir = path.parent().ok_or(Error::NotWritable)?;
            let (file, temp) = tempfile::NamedTempFile::new_in(dir)
                .map_err(|_| Error::NotWritable)?
                .into_parts();
            Ok(Self {
                path,
                temp,
                file: File::from_std(file),
                roots,
            })
        })
        .await
        .map_err(|_| Error::NotWritable)?
    }

    async fn finish(mut self) -> Result<(), Error> {
        self.file.flush().await.map_err(|_| Error::NotWritable)?;
        drop(self.file);
        tokio::task::spawn_blocking(move || {
            let path = local_target(&self.path, &self.roots)?;
            if path != self.path {
                return Err(Error::PathOutsideAllowedRoots);
            }
            self.temp.persist(path).map_err(|_| Error::NotWritable)
        })
        .await
        .map_err(|_| Error::NotWritable)?
    }
}
