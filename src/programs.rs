//! On-demand executable discovery. Only the fixed names below are inspected.
//! This reports file lookup, not engine readiness, permissions to use a tool,
//! or success against a specific path.
use serde_json::{Value, json};
use std::{
    env,
    path::{Path, PathBuf},
};

#[derive(Clone, Copy, PartialEq)]
enum Lookup {
    Missing,
    Unusable,
    Found,
}

fn inspect(path: &Path) -> Lookup {
    match path.metadata() {
        Err(e)
            if matches!(
                e.kind(),
                std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
            ) =>
        {
            return Lookup::Missing;
        }
        Ok(meta) if meta.is_file() => (),
        _ => return Lookup::Unusable,
    }
    #[cfg(target_os = "linux")]
    {
        use rustix::fs::{Access, AtFlags, CWD, accessat};
        if accessat(CWD, path, Access::EXEC_OK, AtFlags::EACCESS).is_err() {
            return Lookup::Unusable;
        }
    }
    Lookup::Found
}

fn search_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    #[cfg(windows)]
    {
        if let Ok(exe) = env::current_exe()
            && let Some(dir) = exe.parent()
        {
            dirs.push(dir.to_owned());
        }
        if let Some(root) = env::var_os("SystemRoot").map(PathBuf::from) {
            dirs.push(root.join("System32"));
            dirs.push(root);
        }
    }
    let path = env::var_os("PATH");
    #[cfg(unix)]
    let path = path.or_else(|| Some("/bin:/usr/bin".into()));
    if let Some(path) = path {
        let paths = env::split_paths(&path);
        #[cfg(windows)]
        let paths = paths.filter(|dir| !dir.as_os_str().is_empty());
        dirs.extend(paths);
    }
    dirs
}

fn locate(dirs: &[PathBuf], name: &str) -> Lookup {
    #[cfg(windows)]
    let filename = if name.contains('.') {
        PathBuf::from(name)
    } else {
        PathBuf::from(format!("{name}.exe"))
    };
    #[cfg(not(windows))]
    let filename = PathBuf::from(name);
    let mut result = Lookup::Missing;
    for dir in dirs {
        match inspect(&dir.join(&filename)) {
            Lookup::Found => return Lookup::Found,
            Lookup::Unusable => result = Lookup::Unusable,
            Lookup::Missing => (),
        }
    }

    result
}

fn program(dirs: &[PathBuf], name: &str) -> Value {
    match locate(dirs, name) {
        Lookup::Found => json!({"candidates":[name], "status":"found", "selected":name}),
        Lookup::Unusable => json!({"candidates":[name], "status":"unusable", "blocked":name}),
        Lookup::Missing => {
            json!({"candidates":[name], "status":"missing", "reason_code":"EXECUTABLE_NOT_FOUND"})
        }
    }
}

/// No vault resolution, credential lookup, application or network requests.
pub fn report() -> Value {
    let dirs = search_dirs();
    let rg = program(&dirs, "rg");
    let curl = program(&dirs, "curl");
    json!({
        "lookup_only":true, "platform":env::consts::OS,
        "tools":{
            "notes.search_rg":rg, "notes.list":rg, "notes.links":rg, "wiki.sources":rg,
            "notes.search_cli":program(&dirs, crate::tools::OBSIDIAN_CLI),
            "notes.search_omnisearch":curl, "notes.search_rest":curl
        }
    })
}
