use serde_json::Value;

pub fn compare_archive(bytes: &[u8], expected: &Value) -> std::io::Result<()> {
    let actual = super::support::inspect(bytes);
    compare(&actual, expected, "archive", false);
    let utf8_names = expected["entries"].as_array().is_some_and(|entries| {
        entries
            .iter()
            .any(|entry| entry["name"].as_str().is_some_and(|name| !name.is_ascii()))
    });
    super::support::check_unzip(bytes, expected["entry_count"] == 0, utf8_names)?;
    Ok(())
}

fn compare(actual: &Value, expected: &Value, location: &str, deflate: bool) {
    match expected {
        Value::Object(object) => {
            let deflate = deflate || expected["compression_method"] == 8;
            for (key, value) in object {
                // Raw DEFLATE streams can differ in length across zlib and miniz.
                // The inspector checks these lengths against each archive's own payload.
                if deflate
                    && (key == "compressed_size"
                        || (key == "lfh_compressed_size" && expected["has_zero_header"] == false))
                {
                    continue;
                }
                compare(&actual[key], value, &format!("{location}.{key}"), deflate);
            }
        }
        Value::Array(values) => {
            assert_eq!(actual.as_array().map(Vec::len), Some(values.len()), "{location}");
            for (index, value) in values.iter().enumerate() {
                compare(&actual[index], value, &format!("{location}[{index}]"), deflate);
            }
        }
        _ => assert_eq!(actual, expected, "{location}"),
    }
}
