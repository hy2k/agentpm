use anyhow::{Context, Result};
use sha2::{Digest, Sha256};
use std::path::Path;

/// Hash a file using agentpm's canonical content rules: text files are hashed
/// with CRLF normalised to LF, binary files byte-for-byte.
pub fn file_sha256(path: &Path) -> Result<String> {
    let bytes = std::fs::read(path).with_context(|| format!("reading {}", path.display()))?;
    Ok(bytes_sha256(&canonical_content(&bytes)))
}

pub fn bytes_sha256(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    format!("sha256:{}", hex(&hasher.finalize()))
}

pub fn canonical_content(bytes: &[u8]) -> Vec<u8> {
    if is_text(bytes) {
        let mut out = Vec::with_capacity(bytes.len());
        let mut i = 0;
        while i < bytes.len() {
            if bytes[i] == b'\r' && i + 1 < bytes.len() && bytes[i + 1] == b'\n' {
                out.push(b'\n');
                i += 2;
            } else {
                out.push(bytes[i]);
                i += 1;
            }
        }
        out
    } else {
        bytes.to_vec()
    }
}

fn is_text(bytes: &[u8]) -> bool {
    !bytes.contains(&0) && std::str::from_utf8(bytes).is_ok()
}

/// Hash a source tree: every file in ascending path order, as
/// `path\0sha256\n`. `files` are repo-relative paths.
pub fn tree_hash(root: &Path, files: &[String]) -> Result<String> {
    let mut sorted = files.to_vec();
    sorted.sort();
    let mut hasher = Sha256::new();
    for rel in sorted {
        let path = root.join(&rel);
        let hash = file_sha256(&path)?;
        hasher.update(rel.as_bytes());
        hasher.update([0u8]);
        hasher.update(hash.trim_start_matches("sha256:").as_bytes());
        hasher.update(b"\n");
    }
    Ok(format!("sha256:{}", hex(&hasher.finalize())))
}

/// Canonical JSON: object keys sorted recursively, compact separators.
pub fn canonical_json(value: &serde_json::Value) -> String {
    let mut out = String::new();
    write_canonical(value, &mut out);
    out
}

fn write_canonical(value: &serde_json::Value, out: &mut String) {
    match value {
        serde_json::Value::Null => out.push_str("null"),
        serde_json::Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        serde_json::Value::Number(n) => out.push_str(&n.to_string()),
        serde_json::Value::String(s) => {
            out.push_str(&serde_json::to_string(s).expect("string serialises"));
        }
        serde_json::Value::Array(items) => {
            out.push('[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                write_canonical(item, out);
            }
            out.push(']');
        }
        serde_json::Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            out.push('{');
            for (i, key) in keys.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                out.push_str(&serde_json::to_string(key).expect("key serialises"));
                out.push(':');
                write_canonical(&map[*key], out);
            }
            out.push('}');
        }
    }
}

fn hex(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write;
        let _ = write!(s, "{b:02x}");
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crlf_is_normalised_for_text() {
        assert_eq!(canonical_content(b"a\r\nb\r\n"), b"a\nb\n");
        assert_eq!(canonical_content(b"a\rb"), b"a\rb");
    }

    #[test]
    fn binary_is_untouched() {
        let bytes = b"a\r\n\0b";
        assert_eq!(canonical_content(bytes), bytes);
    }

    #[test]
    fn canonical_json_sorts_keys() {
        let value: serde_json::Value =
            serde_json::from_str(r#"{"b":1,"a":{"z":true,"y":[1,2]}}"#).unwrap();
        assert_eq!(
            canonical_json(&value),
            r#"{"a":{"y":[1,2],"z":true},"b":1}"#
        );
    }
}
