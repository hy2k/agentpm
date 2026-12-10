use anyhow::{bail, Context, Result};
use serde_json::{Map, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use crate::hash::canonical_json;
use crate::lockfile::{Lock, LockedMcp};
use crate::manifest::Dependency;

pub const DEFAULT_FILE: &str = ".mcp.json";

pub struct McpSync {
    pub file: String,
    pub locked: BTreeMap<String, LockedMcp>,
    pub warnings: Vec<String>,
}

pub fn resolve_file(root: &Path) -> (PathBuf, String) {
    let dot = root.join(".mcp.json");
    if dot.is_file() {
        return (dot, ".mcp.json".to_string());
    }
    let plain = root.join("mcp.json");
    if plain.is_file() {
        return (plain, "mcp.json".to_string());
    }
    (dot, DEFAULT_FILE.to_string())
}

pub fn load_document(path: &Path) -> Result<Value> {
    if !path.is_file() {
        return Ok(serde_json::json!({ "mcpServers": {} }));
    }
    let text =
        std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
    let value: Value =
        serde_json::from_str(&text).with_context(|| format!("parsing {}", path.display()))?;
    if !value.is_object() {
        bail!("{} must contain a JSON object", path.display());
    }
    Ok(value)
}

pub fn save_document(path: &Path, value: &Value) -> Result<()> {
    let mut text = serde_json::to_string_pretty(value).context("serialising MCP config")?;
    text.push('\n');
    crate::util::atomic_write(path, text.as_bytes())
}

fn servers_mut(value: &mut Value) -> Result<&mut Map<String, Value>> {
    let object = value
        .as_object_mut()
        .context("MCP config must be a JSON object")?;
    let entry = object
        .entry("mcpServers".to_string())
        .or_insert_with(|| Value::Object(Map::new()));
    entry
        .as_object_mut()
        .context("mcpServers must be a JSON object")
}

fn definition(value: &Value) -> Value {
    let mut def = value.clone();
    if let Some(object) = def.as_object_mut() {
        object.remove("enabled");
    }
    def
}

pub fn definition_hash(value: &Value) -> String {
    crate::hash::bytes_sha256(canonical_json(&definition(value)).as_bytes())
}

fn set_enabled(value: &mut Value, enabled: bool) {
    if let Some(object) = value.as_object_mut() {
        object.insert("enabled".to_string(), Value::Bool(enabled));
    }
}

pub(crate) fn package_servers(
    checkout: &Path,
    dep_path: Option<&str>,
) -> Result<BTreeMap<String, Value>> {
    let mut found = BTreeMap::new();
    let mut roots = vec![checkout.to_path_buf()];
    if let Some(path) = dep_path {
        roots.push(checkout.join(path));
    }
    for root in roots {
        let path = if root.join(".mcp.json").is_file() {
            root.join(".mcp.json")
        } else if root.join("mcp.json").is_file() {
            root.join("mcp.json")
        } else {
            continue;
        };
        let value = load_document(&path)?;
        if let Some(servers) = value.get("mcpServers").and_then(Value::as_object) {
            for (name, server) in servers {
                found.insert(name.clone(), server.clone());
            }
        }
    }
    Ok(found)
}

/// Declared package servers keyed by name, with the owning dependency label.
/// Duplicate names across dependencies are an error.
pub(crate) fn collect_incoming(
    dependencies: &[(String, Dependency, PathBuf)],
) -> Result<BTreeMap<String, (String, Value)>> {
    let mut incoming: BTreeMap<String, (String, Value)> = BTreeMap::new();
    for (label, dep, checkout) in dependencies {
        if !dep.mcp {
            continue;
        }
        for (name, server) in package_servers(checkout, dep.path.as_deref())? {
            if let Some((other, _)) = incoming.get(&name) {
                bail!("MCP server '{name}' is declared by both '{other}' and '{label}'");
            }
            incoming.insert(name, (label.clone(), server));
        }
    }
    Ok(incoming)
}

pub fn sync(
    root: &Path,
    dependencies: &[(String, Dependency, PathBuf)],
    old_lock: Option<&Lock>,
    force: bool,
    dry_run: bool,
) -> Result<McpSync> {
    let (path, file) = resolve_file(root);
    let mut document = load_document(&path)?;
    let before = document.clone();
    let old_mcp = old_lock.map(|l| l.mcp.clone()).unwrap_or_default();
    let mut warnings = Vec::new();
    let mut locked: BTreeMap<String, LockedMcp> = BTreeMap::new();
    let mut declared = BTreeSet::new();

    // Collect package servers first so collisions between dependencies surface
    // before any mutation.
    let incoming = collect_incoming(dependencies)?;

    {
        let servers = servers_mut(&mut document)?;
        for (name, (label, server)) in &incoming {
            declared.insert(name.clone());
            let incoming_hash = definition_hash(server);
            match servers.get_mut(name) {
                Some(existing) => {
                    let current_hash = definition_hash(existing);
                    match old_mcp.get(name) {
                        Some(old) if old.hash == current_hash => {
                            if incoming_hash != current_hash {
                                let mut replacement = server.clone();
                                set_enabled(&mut replacement, false);
                                *existing = replacement;
                                warnings.push(format!(
                                    "updated MCP server '{name}' from the package; approval reset"
                                ));
                                locked.insert(
                                    name.clone(),
                                    LockedMcp {
                                        dependency: label.clone(),
                                        file: file.clone(),
                                        hash: incoming_hash,
                                        approved: false,
                                    },
                                );
                            } else {
                                locked.insert(
                                    name.clone(),
                                    LockedMcp {
                                        dependency: old.dependency.clone(),
                                        file: file.clone(),
                                        hash: current_hash,
                                        approved: old.approved,
                                    },
                                );
                                set_enabled(existing, old.approved);
                            }
                        }
                        Some(old) => {
                            warnings.push(format!(
                                "kept local MCP server '{name}': definition changed since install"
                            ));
                            locked.insert(name.clone(), old.clone());
                        }
                        None => {
                            if force {
                                let mut replacement = server.clone();
                                set_enabled(&mut replacement, false);
                                *existing = replacement;
                                locked.insert(
                                    name.clone(),
                                    LockedMcp {
                                        dependency: label.clone(),
                                        file: file.clone(),
                                        hash: incoming_hash,
                                        approved: false,
                                    },
                                );
                            } else {
                                warnings.push(format!(
                                    "kept local MCP server '{name}': it is not managed by agentpm (use --force to replace)"
                                ));
                            }
                        }
                    }
                }
                None => {
                    let mut value = server.clone();
                    set_enabled(&mut value, false);
                    servers.insert(name.clone(), value);
                    locked.insert(
                        name.clone(),
                        LockedMcp {
                            dependency: label.clone(),
                            file: file.clone(),
                            hash: incoming_hash,
                            approved: false,
                        },
                    );
                }
            }
        }

        // Prune servers this tool recorded but that are no longer declared.
        for (name, old) in &old_mcp {
            if declared.contains(name) {
                continue;
            }
            if let Some(existing) = servers.get(name) {
                if definition_hash(existing) == old.hash {
                    servers.remove(name);
                } else {
                    warnings.push(format!(
                        "kept local MCP server '{name}': it was edited after install"
                    ));
                }
            }
        }
    }

    if !dry_run && document != before {
        save_document(&path, &document)?;
    }

    Ok(McpSync {
        file,
        locked,
        warnings,
    })
}

pub fn set_approval(root: &Path, lock: &mut Lock, server: &str, approved: bool) -> Result<()> {
    let entry = lock
        .mcp
        .get(server)
        .with_context(|| format!("server '{server}' is not managed by agentpm"))?
        .clone();
    let path = root.join(&entry.file);
    let mut document = load_document(&path)?;
    {
        let servers = servers_mut(&mut document)?;
        let value = servers
            .get_mut(server)
            .with_context(|| format!("server '{server}' is missing from {}", path.display()))?;
        set_enabled(value, approved);
    }
    save_document(&path, &document)?;
    if let Some(entry) = lock.mcp.get_mut(server) {
        entry.approved = approved;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn write(path: &Path, body: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let mut f = std::fs::File::create(path).unwrap();
        f.write_all(body.as_bytes()).unwrap();
    }

    #[test]
    fn canonical_definition_ignores_enabled() {
        let a: Value = serde_json::from_str(r#"{"command":"x","enabled":false}"#).unwrap();
        let b: Value = serde_json::from_str(r#"{"enabled":true,"command":"x"}"#).unwrap();
        assert_eq!(definition_hash(&a), definition_hash(&b));
    }

    #[test]
    fn new_servers_are_staged_disabled() {
        let root = tempfile::tempdir().unwrap();
        let pkg = tempfile::tempdir().unwrap();
        write(
            &pkg.path().join(".mcp.json"),
            r#"{"mcpServers":{"demo":{"command":"demo"}}}"#,
        );
        let dep = Dependency {
            git: "https://example.com/demo".into(),
            path: None,
            git_ref: "v1".into(),
            skills: None,
            include: None,
            exclude: None,
            mcp: true,
        };
        let sync = sync(
            root.path(),
            &[("demo".into(), dep, pkg.path().to_path_buf())],
            None,
            false,
            false,
        )
        .unwrap();
        assert!(!sync.locked["demo"].approved);
        let text = std::fs::read_to_string(root.path().join(".mcp.json")).unwrap();
        assert!(text.contains("\"enabled\": false"));
    }
}
