//! Local terminal preferences and shared Host configuration paths.

pub mod extensions;
mod settings;

use std::io::{self, Write};
use std::path::{Path, PathBuf};

pub use settings::{Remote, Settings, ThemeKind, Ui, editor_command, save_theme};

/// The current user's native home directory.
pub fn home_dir() -> Option<PathBuf> {
    std::env::home_dir()
}

/// One resolved configuration directory shared with the embedded Host.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConfigDirectory {
    directory: PathBuf,
    data_root: PathBuf,
}

impl ConfigDirectory {
    pub fn resolve(config_dir: Option<&Path>, data_root: Option<&Path>) -> Result<Self, String> {
        let paths = minicore_host_core::config::resolve_config_paths(config_dir, data_root)
            .map_err(|error| error.to_string())?;
        Ok(Self {
            directory: paths.config_dir,
            data_root: paths.data_root,
        })
    }

    pub fn dir(&self) -> &Path {
        &self.directory
    }

    pub fn ui_file(&self) -> PathBuf {
        self.directory.join("tui.json")
    }

    pub fn extensions_file(&self) -> PathBuf {
        self.dir().join("extensions.json")
    }

    pub fn commands_dir(&self) -> PathBuf {
        self.directory.join("commands")
    }

    pub fn data_root(&self) -> &Path {
        &self.data_root
    }

    pub fn history_file(&self) -> PathBuf {
        self.data_root.join("tui").join("history.jsonl")
    }

    fn is_fresh(&self) -> Result<bool, String> {
        let host_json = self.directory.join("host.json");
        std::fs::exists(&host_json)
            .map(|exists| !exists)
            .map_err(|error| format!("{}: {error}", host_json.display()))
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct ConfigError {
    file: PathBuf,
    line: Option<usize>,
    message: String,
}

impl std::fmt::Display for ConfigError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.file.display())?;
        if let Some(line) = self.line {
            write!(f, ":{line}")?;
        }
        write!(f, ": {}", self.message)
    }
}

impl std::error::Error for ConfigError {}

impl ConfigError {
    fn io(file: &Path, error: &std::io::Error) -> Self {
        Self {
            file: file.to_owned(),
            line: None,
            message: error.to_string(),
        }
    }
}

fn load_settings(file: &Path) -> Result<Settings, ConfigError> {
    let text = match std::fs::read_to_string(file) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(Settings::default());
        }
        Err(error) => return Err(ConfigError::io(file, &error)),
    };
    serde_json::from_str(&text).map_err(|error| ConfigError {
        file: file.to_owned(),
        line: Some(error.line()),
        message: error.to_string(),
    })
}

pub fn load_ui(directory: &ConfigDirectory) -> Result<Ui, ConfigError> {
    load_settings(&directory.ui_file()).map(|settings| settings.ui)
}

pub struct Launch {
    pub ui: Ui,
    pub remote: Remote,
    pub config_dir: PathBuf,
    pub data_root: PathBuf,
}

pub enum Prepared {
    FirstRun(String),
    Launch(Box<Launch>),
}

/// Reads only terminal preferences; Host owns loading business configuration.
pub fn prepare(directory: &ConfigDirectory, workspace: Option<&Path>) -> Result<Prepared, String> {
    let settings = load_settings(&directory.ui_file()).map_err(|error| error.to_string())?;
    if directory.is_fresh()? {
        let created = write_scaffold(directory, workspace)?;
        return Ok(Prepared::FirstRun(first_run_message(directory, &created)));
    }
    Ok(Prepared::Launch(Box::new(Launch {
        ui: settings.ui,
        remote: settings.remote,
        config_dir: directory.dir().to_owned(),
        data_root: directory.data_root().to_owned(),
    })))
}

fn write_scaffold(
    directory: &ConfigDirectory,
    workspace: Option<&Path>,
) -> Result<Vec<PathBuf>, String> {
    let mut created =
        minicore_host_core::config::create_config_directory(directory.dir(), workspace)
            .map_err(|error| error.to_string())?;
    let text =
        serde_json::to_string_pretty(&Settings::default()).map_err(|error| error.to_string())?;
    let path = directory.ui_file();
    if create_new(&path, &format!("{text}\n"))
        .map_err(|error| format!("{}: {error}", path.display()))?
    {
        created.push(path);
    }
    std::fs::create_dir_all(directory.commands_dir()).map_err(|error| error.to_string())?;
    Ok(created)
}

fn create_new(path: &Path, text: &str) -> io::Result<bool> {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    match options.open(path) {
        Ok(mut file) => {
            file.write_all(text.as_bytes())?;
            Ok(true)
        }
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => Ok(false),
        Err(error) => Err(error),
    }
}

fn first_run_message(directory: &ConfigDirectory, created: &[PathBuf]) -> String {
    let files = created
        .iter()
        .map(|path| format!("  {}", path.display()))
        .collect::<Vec<_>>()
        .join("\n");
    format!(
        "Created initial JSON configuration:\n{files}\n\n\
Edit {}: under providers, set baseurl to the API root (for example, https://provider.example/v1).\n\
Set api to chat_completions or responses, and configure the model ID and capabilities under models.\n\
For api_key, prefer an environment reference such as $MINICORE_MODEL_KEY. Export it before starting.\n\
Edit agents/*.json for named Agents and Session defaults; roles/*.json holds reusable Roles; prompts/*.md holds customizable Markdown prompt files.\n\
The sample Agent uses the workspace selected during initialization.\n\
Host loads this directory on every start and creates or updates declared Agents.\n\
Existing Sessions keep their own configuration. Use /reload to apply later file changes.\n\
Run minicore-tui again when ready. Runtime data is stored in {}.",
        directory.dir().join("host.json").display(),
        directory.data_root().display()
    )
}

pub(crate) fn write_atomic(path: &Path, text: &str, mode: u32) -> std::io::Result<()> {
    use std::io::Write;
    let mut temp = path.as_os_str().to_owned();
    temp.push(format!(".{}.tmp", std::process::id()));
    let temp = PathBuf::from(temp);
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(mode);
    }
    #[cfg(not(unix))]
    let _ = mode;
    options.open(&temp)?.write_all(text.as_bytes())?;
    std::fs::rename(&temp, path)
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod directory_tests {
    use super::*;

    #[test]
    fn local_preferences_and_templates_use_config_while_recall_follows_data_root() {
        let temp = tempfile::tempdir().unwrap();
        let config = temp.path().join("config");
        let data = temp.path().join("store");
        let directory = ConfigDirectory::resolve(Some(&config), Some(&data)).unwrap();
        assert_eq!(directory.dir(), config);
        assert_eq!(directory.ui_file(), config.join("tui.json"));
        assert_eq!(directory.commands_dir(), config.join("commands"));
        assert_eq!(directory.data_root(), data);
        assert_eq!(
            directory.history_file(),
            data.join("tui").join("history.jsonl")
        );
    }

    #[test]
    fn missing_host_is_fresh_even_when_agent_and_role_directories_exist() {
        let temp = tempfile::tempdir().unwrap();
        let config = temp.path().join("config");
        std::fs::create_dir_all(config.join("agents")).unwrap();
        std::fs::create_dir_all(config.join("roles")).unwrap();
        let directory = ConfigDirectory::resolve(Some(&config), None).unwrap();
        assert!(directory.is_fresh().unwrap());
        std::fs::write(config.join("host.json"), "{}").unwrap();
        assert!(!directory.is_fresh().unwrap());
    }

    #[test]
    fn data_root_default_is_independent_of_the_config_override() {
        let directory = ConfigDirectory::resolve(Some(Path::new("relative-config")), None).unwrap();
        assert!(directory.dir().is_absolute());
        assert_eq!(
            directory.data_root(),
            std::env::home_dir().unwrap().join(".minicore/data")
        );
    }
}
