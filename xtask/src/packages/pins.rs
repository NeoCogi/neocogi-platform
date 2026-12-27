//! Check declarations before resolution. A selected archive says nothing about
//! whether the same consumer could resolve to a later incompatible release.
use super::{CONTRACTS, RELEASE_ORDER, SDK, SHIM};
use anyhow::{Context, Result, ensure};
use std::collections::HashSet;
use toml::Value;

/// Internal edges in a manifest. Only normal unconditional edges count toward
/// the SDK and provider requirements, even if a target happens to match today.
struct Edge<'a> {
    /// Real package identity after Cargo renaming.
    package: &'a str,
    /// A dependency of all normal builds.
    required: bool,
    /// Literal declaration, used to qualify feature choices in the guides.
    value: &'a Value,
}

/// Check one dependency, preserving the real package behind an alias. Only
/// documented local examples may override a registry source.
fn dependency<'a>(key: &'a str, value: &'a Value, version: &str, checkout: bool, normal: bool) -> Result<Option<Edge<'a>>> {
    let valid = |name: &str| !name.is_empty() && name.chars().all(|c| c.is_alphanumeric() || matches!(c, '-' | '_'));
    ensure!(valid(key), "invalid dependency name {key:?}");
    let (package, req, path, optional) = if let Some(version) = value.as_str() {
        (key, version, None, false)
    } else {
        let fields = value.as_table().context("expected a string or dependency table")?;
        ensure!(
            !["git", "branch", "tag", "rev", "registry", "registry-index", "workspace"]
                .iter()
                .any(|field| fields.contains_key(*field)),
            "nonregistry dependency"
        );
        let string = |name: &str| {
            fields
                .get(name)
                .map(|v| v.as_str().with_context(|| format!("expected a string for {name}")))
                .transpose()
        };
        let package = string("package")?.unwrap_or(key);
        let path = string("path")?;
        ensure!(path.is_none() || (checkout && RELEASE_ORDER.contains(&package)), "nonregistry dependency");
        let optional = fields
            .get("optional")
            .map(|v| v.as_bool().context("invalid optional flag"))
            .transpose()?
            .unwrap_or(false);
        (package, string("version")?.context("missing version")?, path, optional)
    };
    ensure!(valid(package) && !req.trim().is_empty(), "invalid package {package:?} or requirement {req:?}");
    if !RELEASE_ORDER.contains(&package) {
        return Ok(None);
    }
    ensure!(req == format!("={version}"), "{package} requires ={version}, found {req:?}");
    if checkout {
        let expected = format!("../neocogi-platform/crates/{}", package.strip_prefix("neocogi-").unwrap());
        ensure!(path == Some(&expected), "expected checkout path {expected}, found {path:?}");
    }
    Ok(Some(Edge {
        package,
        required: normal && !optional,
        value,
    }))
}

/// Inspect every Cargo section before testing which edges are unconditional.
fn edges<'a>(manifest: &'a Value, version: &str, checkout: bool) -> Result<Vec<Edge<'a>>> {
    ensure!(
        manifest.get("patch").is_none() && manifest.get("replace").is_none(),
        "nonregistry dependency override"
    );
    let mut tables = vec![("root", manifest)];
    if let Some(targets) = manifest.get("target") {
        for (target, table) in targets.as_table().context("invalid target table")? {
            tables.push((target, table));
        }
    }
    let mut edges = Vec::new();
    for (index, (scope, table)) in tables.into_iter().enumerate() {
        ensure!(table.is_table(), "invalid table for {scope}");
        for section in ["dependencies", "build-dependencies", "dev-dependencies"] {
            let Some(values) = table.get(section) else { continue };
            for (key, value) in values.as_table().with_context(|| format!("invalid {scope}.{section}"))? {
                if let Some(edge) = dependency(key, value, version, checkout, index == 0 && section == "dependencies")
                    .map_err(|err| anyhow::anyhow!("{scope}.{section}.{key}: {err}"))?
                {
                    edges.push(edge);
                }
            }
        }
    }
    Ok(edges)
}

/// Registry manifests include the two extracted test applications, which have
/// their own dependencies and need no mandatory SDK or provider edge.
pub(super) fn registry(manifest: &Value, owner: &str, version: &str) -> Result<()> {
    let all = edges(manifest, version, false).map_err(|e| anyhow::anyhow!("{owner} Cargo.toml: {e}"))?;
    let needed = match owner {
        SDK => CONTRACTS,
        SHIM => SDK,
        _ => return Ok(()),
    };
    ensure!(
        all.iter().any(|edge| edge.required && edge.package == needed),
        "{owner} Cargo.toml needs an unconditional dependency on {needed}"
    );
    Ok(())
}

/// The marked examples are short, complete Cargo tables. Enforce their
/// dependency, source mode and exact feature choice independently of the links.
pub(super) fn guide(owner: &str, readme: &str, version: &str) -> Result<()> {
    let roles: &[&str] = match owner {
        SDK => &["sdk-default", "sdk-vulkan"],
        SHIM => &["shim-build", "contracts-caller"],
        _ => &[],
    };
    let mut missing = HashSet::new();
    for role in roles {
        for mode in ["registry", "checkout"] {
            missing.insert(format!("{role}-{mode}"));
        }
    }
    let mut lines = readme.lines().map(str::trim);
    let mut marker = None;
    while let Some(line) = lines.next() {
        if line.starts_with("<!-- example:") {
            ensure!(marker.is_none(), "duplicate example marker");
            marker = Some(
                line.strip_prefix("<!-- example: ")
                    .and_then(|s| s.strip_suffix(" -->"))
                    .context("invalid example marker")?,
            );
            continue;
        }
        let fence = if line.starts_with("```") {
            "```"
        } else if line.starts_with("~~~") {
            "~~~"
        } else {
            ensure!(marker.is_none(), "example must immediately precede TOML");
            continue;
        };
        // Markdown permits a longer opening fence and attributes after the language.
        let delimiter = fence.as_bytes()[0];
        let width = line.bytes().take_while(|c| *c == delimiter).count();
        let toml = line[width..].split_whitespace().next().is_some_and(|lang| lang.eq_ignore_ascii_case("toml"));
        ensure!(marker.is_none() || toml, "example requires TOML");
        let mut block = String::new();
        loop {
            let next = lines.next().context("unclosed fenced example")?;
            if next.len() >= width && next.bytes().all(|c| c == delimiter) {
                break;
            }
            block.push_str(next);
            block.push('\n');
        }
        if !toml {
            continue;
        }
        let manifest = toml::from_str::<Value>(&block)?;
        let checkout = marker.is_some_and(|s| s.ends_with("-checkout"));
        let found = edges(&manifest, version, checkout)?;
        if found.is_empty() && marker.is_none() {
            ensure!(!block.contains("neocogi-platform"), "unmarked or incomplete Platform example");
            continue;
        }
        let name = marker.take().context("unmarked Platform example")?;
        // Supplemental examples can describe several pinned edges. They
        // never satisfy a required SDK or shim integration example.
        if matches!(name, "platform-registry" | "platform-checkout") {
            ensure!(!found.is_empty(), "empty Platform example");
            continue;
        }
        let role = name.rsplit_once('-').context("invalid example role")?.0;
        let expected = match role {
            "sdk-default" | "sdk-vulkan" => SDK,
            "shim-build" => SHIM,
            "contracts-caller" => CONTRACTS,
            _ => anyhow::bail!("unknown example {name}"),
        };
        ensure!(missing.remove(name), "duplicate or unexpected example {name}");
        let [edge] = found.as_slice() else {
            anyhow::bail!("{name} requires exactly one Platform dependency")
        };
        ensure!(edge.package == expected && edge.required, "invalid normal dependency for {name}");
        if let Some(fields) = edge.value.as_table() {
            ensure!(
                fields
                    .keys()
                    .all(|key| matches!(key.as_str(), "package" | "version" | "optional" | "path" | "default-features" | "features")),
                "unsupported field in {name}"
            );
        }
        let default = matches!(role, "sdk-default" | "shim-build");
        let features = edge.value.get("features");
        ensure!(
            edge.value.get("default-features").map_or(default, |v| v.as_bool() == Some(default)),
            "invalid default-features for {name}"
        );
        if role == "sdk-vulkan" {
            ensure!(features == Some(&Value::Array(vec![Value::String("vulkan".into())])), "invalid Vulkan features");
        } else {
            ensure!(features.is_none(), "unexpected features for {name}");
        }
    }
    ensure!(marker.is_none() && missing.is_empty(), "missing or incomplete examples {missing:?}");
    Ok(())
}
