//! Local-only panel catalog. Host discovery never supplies executable UI configuration.
use std::collections::{BTreeMap, BTreeSet};

use minicore_host_protocol::ExtensionId;
use serde::{
    Deserialize, Deserializer,
    de::{self, IgnoredAny, MapAccess, Visitor, value::MapAccessDeserializer},
};

use super::{ConfigDirectory, ConfigError};

// Derived struct visitors also accept positional arrays. Only forward maps,
// keeping Serde's duplicate-field checks and skipping other clients in place.
#[derive(Debug, Default)]
struct Object<T>(T);

impl<'de, T: Deserialize<'de>> Deserialize<'de> for Object<T> {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct Fields<T>(std::marker::PhantomData<T>);
        impl<'de, T: Deserialize<'de>> Visitor<'de> for Fields<T> {
            type Value = Object<T>;

            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("a JSON object")
            }

            fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<Self::Value, A::Error> {
                T::deserialize(MapAccessDeserializer::new(map)).map(Object)
            }
        }
        d.deserialize_map(Fields(std::marker::PhantomData))
    }
}

fn unique_entries<'de, D: Deserializer<'de>>(
    d: D,
) -> Result<BTreeMap<String, LocalExtensionEntry>, D::Error> {
    struct Entries;
    impl<'de> Visitor<'de> for Entries {
        type Value = BTreeMap<String, LocalExtensionEntry>;

        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("an object with unique extension IDs")
        }

        fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
            let mut entries = BTreeMap::new();
            while let Some((id, Object(entry))) = map.next_entry()? {
                if entries.insert(id, entry).is_some() {
                    return Err(de::Error::custom("duplicate extension ID"));
                }
            }
            Ok(entries)
        }
    }
    d.deserialize_map(Entries)
}

#[derive(Debug, Default)]
pub struct LocalExtensions {
    dependency_order: Vec<String>,
    extensions: BTreeMap<String, LocalExtensionEntry>,
}

#[derive(Debug, Deserialize)]
pub struct LocalExtensionEntry {
    #[serde(default = "enabled")]
    pub enabled: bool,
    #[serde(default)]
    pub depends_on: Vec<String>,
    #[serde(default, deserialize_with = "backend_present")]
    backend: bool,
    #[serde(default)]
    ui: Object<Ui>,
}

fn backend_present<'de, D: Deserializer<'de>>(d: D) -> Result<bool, D::Error> {
    IgnoredAny::deserialize(d).map(|_| true)
}

fn enabled() -> bool {
    true
}

// Serde's derived map visitor skips other clients with IgnoredAny.
#[derive(Debug, Default, Deserialize)]
struct Ui {
    #[serde(default)]
    tui: Object<Tui>,
}

#[derive(Debug, Default, Deserialize)]
struct Tui {
    #[serde(default, deserialize_with = "panel_list")]
    panels: Vec<PanelSpec>,
}

fn panel_list<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<PanelSpec>, D::Error> {
    Ok(Vec::<Object<PanelSpec>>::deserialize(d)?
        .into_iter()
        .map(|Object(panel)| panel)
        .collect())
}

impl LocalExtensionEntry {
    pub fn has_backend(&self) -> bool {
        self.backend
    }

    pub fn panels(&self) -> &[PanelSpec] {
        &self.ui.0.tui.0.panels
    }
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum PanelSlot {
    Workspace,
    Modal,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct PanelSpec {
    pub id: String,
    pub title: String,
    pub slot: PanelSlot,
    #[serde(default)]
    pub requires_backend: bool,
    pub width_percent: Option<u16>,
    pub height_percent: Option<u16>,
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
    pub cwd: Option<String>,
}

impl PanelSpec {
    fn valid(&self) -> bool {
        valid_panel_id(&self.id)
            && !self.title.trim().is_empty()
            && [self.width_percent, self.height_percent]
                .into_iter()
                .flatten()
                .all(|n| self.slot == PanelSlot::Modal && (10..=100).contains(&n))
            && !self.command.trim().is_empty()
            && !self.command.contains('\0')
            && !self.args.iter().chain(&self.cwd).any(|s| s.contains('\0'))
    }
}

pub(crate) fn valid_panel_id(id: &str) -> bool {
    id.as_bytes().first().is_some_and(u8::is_ascii_alphanumeric)
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

impl LocalExtensions {
    pub fn load(directory: &ConfigDirectory) -> Result<Self, ConfigError> {
        let file = directory.extensions_file();
        let bytes = match std::fs::read(&file) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(e) => return Err(ConfigError::io(&file, &e)),
        };
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct File {
            #[serde(deserialize_with = "unique_entries")]
            extensions: BTreeMap<String, LocalExtensionEntry>,
        }
        let Object(File { extensions }) =
            serde_json::from_slice(&bytes).map_err(|e| ConfigError {
                file: file.clone(),
                line: Some(e.line()),
                message: "Invalid extensions configuration".into(),
            })?;
        let mut catalog = Self {
            extensions,
            dependency_order: Vec::new(),
        };
        catalog.dependency_order = catalog.validate().map_err(|message| ConfigError {
            file,
            line: None,
            message: message.into(),
        })?;
        Ok(catalog)
    }

    fn validate(&self) -> Result<Vec<String>, &'static str> {
        for (id, entry) in &self.extensions {
            let mut deps = BTreeSet::new();
            if id.parse::<ExtensionId>().is_err()
                || entry.depends_on.iter().any(|dep| {
                    dep == id || dep.parse::<ExtensionId>().is_err() || !deps.insert(dep)
                })
            {
                return Err("Invalid extension ID or dependency");
            }
            let mut ids = BTreeSet::new();
            if entry
                .panels()
                .iter()
                .any(|p| !p.valid() || !ids.insert(&p.id))
            {
                return Err("Invalid TUI panel or duplicate panel ID");
            }
        }
        // Explicit DFS stack: dependency chains can be much deeper than the JSON.
        let mut order = Vec::with_capacity(self.extensions.len());
        let mut visiting = BTreeSet::new();
        let mut done = BTreeSet::new();
        for root in self.extensions.keys() {
            let mut stack = vec![(root, false)];
            while let Some((id, leaving)) = stack.pop() {
                if leaving {
                    visiting.remove(id);
                    done.insert(id);
                    order.push(id.clone());
                } else if !done.contains(id)
                    && let Some(entry) = self.extensions.get(id)
                {
                    if !visiting.insert(id) {
                        return Err("Extension dependency cycle");
                    }
                    stack.push((id, true));
                    stack.extend(entry.depends_on.iter().map(|dep| (dep, false)));
                }
            }
        }
        Ok(order)
    }

    /// A root may expose pure UI even when its backend is down. As a dependency
    /// it must also have a ready backend if one was declared locally.
    fn available(&self, host: &BTreeSet<ExtensionId>) -> BTreeSet<&str> {
        let mut available = BTreeSet::new();
        for id in &self.dependency_order {
            let entry = &self.extensions[id];
            if entry.enabled
                && entry.depends_on.iter().all(|dep| {
                    let ready = host.contains(dep.as_str());
                    match self.extensions.get(dep) {
                        Some(local) => {
                            available.contains(dep.as_str()) && (!local.has_backend() || ready)
                        }
                        None => ready,
                    }
                })
            {
                available.insert(id.as_str());
            }
        }
        available
    }

    pub fn runnable_panels<'a>(
        &'a self,
        host: &'a BTreeSet<ExtensionId>,
    ) -> impl Iterator<Item = (&'a str, &'a PanelSpec)> {
        self.available(host).into_iter().flat_map(move |id| {
            let backend = host.contains(id);
            self.extensions[id]
                .panels()
                .iter()
                .filter(move |panel| !panel.requires_backend || backend)
                .map(move |panel| (id, panel))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};
    use std::fs;

    fn load(entries: Value) -> Result<LocalExtensions, ConfigError> {
        load_raw(&json!({"extensions": entries}).to_string())
    }

    fn load_raw(data: &str) -> Result<LocalExtensions, ConfigError> {
        let temp = tempfile::tempdir().unwrap();
        let dir = ConfigDirectory::resolve(Some(temp.path()), Some(temp.path())).unwrap();
        fs::write(dir.extensions_file(), data).unwrap();
        LocalExtensions::load(&dir)
    }

    #[test]
    fn rejects_duplicate_keys_and_positional_arrays() {
        assert!(load(json!({})).unwrap().extensions.is_empty());
        for data in [
            "{}",
            r#"{"extensions":{},"extensions":{}}"#,
            r#"{"extensions":{"demo":{},"demo":{}}}"#,
            r#"{"extensions":{"demo":{},"de\u006do":{}}}"#,
            r#"{"extensions":{"demo":{"enabled":false,"enabled":true}}}"#,
            r#"{"extensions":{"demo":{"ui":{"tui":{},"tui":{}}}}}"#,
            r#"{"extensions":{"demo":{"ui":{"tui":{"panels":[],"panels":[]}}}}}"#,
            r#"{"extensions":{"demo":{"ui":{"tui":{"panels":[{"id":"x","title":"X","slot":"modal","command":"private-value","command":"ok"}]}}}}}"#,
            "[{}]",
            r#"{"extensions":[]}"#,
            r#"{"extensions":{"demo":[true,[],{}]}}"#,
            r#"{"extensions":{"demo":{"ui":[{}]}}}"#,
            r#"{"extensions":{"demo":{"ui":{"tui":[[]]}}}}"#,
            r#"{"extensions":{"demo":{"ui":{"tui":{"panels":[["x","X","modal",false,null,null,"ok",[],null]]}}}}}"#,
        ] {
            let error = load_raw(data).unwrap_err();
            assert!(error.line.is_some());
            assert!(!error.to_string().contains("private-value"));
        }
    }

    #[test]
    fn missing_is_empty_but_read_and_parse_errors_are_redacted() {
        let temp = tempfile::tempdir().unwrap();
        let dir = ConfigDirectory::resolve(Some(temp.path()), Some(temp.path())).unwrap();
        let file = temp.path().join("extensions.json");
        assert!(LocalExtensions::load(&dir).unwrap().extensions.is_empty());
        fs::create_dir(&file).unwrap();
        assert!(LocalExtensions::load(&dir).is_err());
        fs::remove_dir(&file).unwrap();
        for data in [
            "{",
            r#"{"extensions":{"demo":{"enabled":"private-value"}}}"#,
        ] {
            fs::write(&file, data).unwrap();
            let err = LocalExtensions::load(&dir).unwrap_err();
            assert!(err.line.is_some());
            assert!(!err.to_string().contains("private-value"));
        }
    }

    #[test]
    fn local_panels_ignore_other_clients_and_gate_backend_individually() {
        let catalog = load(json!({
            "demo": {"backend":{},"ui":{"web":false,"tui":{"panels":[
                {"id":"main","title":"Main","slot":"workspace","command":"demo"},
                {"id":"popup","title":"Popup","slot":"modal","width_percent":10,"height_percent":100,"command":"demo","requires_backend":true}
            ]}}},
            "other": {"backend":[1,2,3], "ui":{"web":{"panels":42}}}
        })).unwrap();
        assert!(catalog.extensions["other"].panels().is_empty());
        assert_eq!(
            catalog
                .runnable_panels(&BTreeSet::new())
                .map(|(_, p)| p.id.as_str())
                .collect::<Vec<_>>(),
            ["main"]
        );
        let host = BTreeSet::from(["demo".parse().unwrap()]);
        assert_eq!(catalog.runnable_panels(&host).count(), 2);
    }

    #[test]
    fn rejects_duplicate_self_and_cyclic_dependencies_even_when_disabled() {
        for entries in [
            json!({"a":{"depends_on":["b","b"]}}),
            json!({"a":{"depends_on":["a"]}}),
            json!({"a":{"depends_on":["b"]},"b":{"depends_on":["c"]},"c":{"enabled":false,"depends_on":["a"]}}),
        ] {
            assert!(load(entries).is_err());
        }
    }

    #[test]
    fn backend_dependencies_require_current_host_readiness_at_every_depth() {
        let catalog = load(json!({
            "a":{"depends_on":["b"]}, "b":{"depends_on":["c"]}, "c":{"backend":{}},
            "ui":{"depends_on":["base"]}, "base":{},
            "off":{"enabled":false,"backend":{}}, "blocked":{"depends_on":["off"]}
        }))
        .unwrap();
        let unavailable = BTreeSet::new(); // Disabled and non-ready packages are excluded.
        let ready = BTreeSet::from(["c".parse().unwrap(), "off".parse().unwrap()]);
        for id in ["a", "b"] {
            assert!(!catalog.available(&unavailable).contains(id));
            assert!(catalog.available(&ready).contains(id));
        }
        assert!(catalog.available(&BTreeSet::new()).contains("ui"));
        assert!(!catalog.available(&ready).contains("off"));
        assert!(!catalog.available(&ready).contains("blocked"));
    }

    #[test]
    fn host_can_supply_missing_transitive_dependencies_but_not_disabled_ones() {
        let catalog = load(json!({"a":{"depends_on":["b"]}, "b":{"depends_on":["remote"]}, "c":{"depends_on":["off"]}, "off":{"enabled":false}})).unwrap();
        let host = BTreeSet::from(["remote".parse().unwrap(), "off".parse().unwrap()]);
        assert!(!catalog.available(&BTreeSet::new()).contains("a"));
        assert!(catalog.available(&host).contains("a"));
        assert!(!catalog.available(&host).contains("c"));
        assert!(!catalog.available(&host).contains("remote"));
    }

    #[test]
    fn rejects_bad_panel_ids_sizes_and_launch_arguments() {
        let panel = json!({"id":"one","title":"Title","slot":"modal","command":"tool"});
        let panels = |list: Value| load(json!({"demo":{"ui":{"tui":{"panels":list}}}}));
        assert!(panels(json!([panel, panel])).is_err());
        for patch in [
            json!({"id":""}),
            json!({"id":"a:b"}),
            json!({"id":"a b"}),
            json!({"title":" "}),
            json!({"slot":"workspace","width_percent":50}),
            json!({"width_percent":9}),
            json!({"height_percent":101}),
            json!({"command":""}),
            json!({"command":"x\0"}),
            json!({"args":["x\0"]}),
            json!({"cwd":"\0"}),
        ] {
            let mut invalid = panel.clone();
            invalid
                .as_object_mut()
                .unwrap()
                .extend(patch.as_object().unwrap().clone());
            assert!(panels(json!([invalid])).is_err(), "{patch}");
        }
    }
}
