//! Plugins: folders in ~/.config/dewim/plugins with a plugin.json and one JavaScript file.
//!
//! The interface runs them in workers (src/plugin-host.ts). Here is what must not depend
//! on it: which plugins the user allowed, word for word, and what those may do to files,
//! programs and the network. Each such command names the plugin and is checked again.

use crate::{desktop_app, files, os::{self, path_text}, search, settings, tool, trust, Json, Res};
use std::{
    fs,
    io::ErrorKind,
    path::{Component, Path, PathBuf},
    sync::Mutex,
};

mod manifest;
mod net;

const MAX_CODE: u64 = 1024 * 1024;
const MAX_MANIFEST: u64 = 64 * 1024;
const MAX_FILE: u64 = 4 * 1024 * 1024;
const MAX_STORE: usize = 1024 * 1024;
const MAX_OUTPUT: u64 = 2 * 1024 * 1024;
/// One change to the plugins or their data at a time.
static LOCK: Mutex<()> = Mutex::new(());

const TYPES: &str = include_str!("../../docs/dewim-plugin.d.ts");
const EXAMPLE_MANIFEST: &str = include_str!("plugins/example.json");
const EXAMPLE_CODE: &str = include_str!("plugins/example.js");

pub fn handle(cmd: &str, a: &Json) -> Res {
    Place::own()?.handle(cmd, a)
}

/// Where plugins and what Dewim knows about them are.
struct Place {
    /// plugins/<id>/ is the plugin, for the user to edit.
    plugins: PathBuf,
    /// plugin-data/<id>/ has the plugin.json and main.js that the user allowed, state.json and storage.json.
    data: PathBuf,
}

/// A plugin's two files.
#[derive(PartialEq)]
struct Source {
    manifest: String,
    code: String,
}

impl Place {
    fn own() -> Result<Place, String> {
        let settings = settings::path()?;
        Ok(Place { plugins: settings.with_file_name("plugins"), data: settings.with_file_name("plugin-data") })
    }

    fn handle(&self, cmd: &str, a: &Json) -> Res {
        if matches!(cmd, "install" | "allow" | "set" | "remove" | "create" | "save") {
            let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
            return self.change(cmd, a);
        }
        match cmd {
            "list" => Ok(obj! { "dir" => path_text(&self.plugins), "plugins" => self.list() }),
            // The files of a plugin that isn't installed, to show what it asks for.
            "take" => {
                let source = match a.get("url").as_str() {
                    Some(url) => net::clone(url)?,
                    None => read_source(Path::new(a.str_arg("folder")?))?,
                };
                let info = manifest::parse(&source.manifest)?;
                let id = info.str_arg("id")?;
                let there = fs::symlink_metadata(self.plugins.join(id)).is_ok();
                let before = there.then(|| self.info(id).unwrap_or_else(|_| obj! { "version" => "?" }));
                Ok(shown(info, source, before))
            }
            "review" => {
                let id = id_arg(a)?;
                let (info, source) = self.installed(id)?;
                Ok(shown(info, source, self.approved(id).ok().and_then(|s| manifest::parse(&s.manifest).ok())))
            }
            "start" => {
                let id = id_arg(a)?;
                if self.state(id) != "ok" || !self.is_on(id) {
                    return Err("This plugin has to be allowed first.".into());
                }
                let code = self.approved(id)?.code;
                Ok(obj! { "info" => self.info(id)?, "code" => code })
            }
            "stop" => {
                tool::stop(&job(id_arg(a)?));
                Ok(Json::Null)
            }
            "open_folder" => {
                desktop_app::open_folder(&self.plugins.join(id_arg(a)?)).map(|_| Json::Null)
            }
            "files" => {
                self.need(a, "files:read")?;
                search::handle("files", &obj! { "root" => a.str_arg("root")? })
            }
            "path" => {
                self.need(a, "files:read")?;
                self.inside(a).map(|p| path_text(&p).into())
            }
            "read" => {
                self.need(a, "files:read")?;
                text_file(&self.inside(a)?, MAX_FILE).map(Json::from)
            }
            "write" => {
                self.need(a, "files:write")?;
                let text = a.str_arg("text")?;
                if text.len() as u64 > MAX_FILE {
                    return Err("This text is too large for a plugin to write.".into());
                }
                files::write_atomic(&self.inside(a)?, text.as_bytes()).map(|_| Json::Null)
            }
            "run" => {
                trust::require(a.str_arg("root")?)?;
                self.run(a)
            }
            "fetch" => net::fetch(&self.need(a, "network")?, a, &job(id_arg(a)?)),
            "load" => {
                self.on(a)?;
                Ok(self.store(id_arg(a)?)?.get(a.str_arg("key")?).clone())
            }
            "keys" => {
                self.on(a)?;
                Ok(self.store(id_arg(a)?)?.keys().cloned().collect::<Vec<_>>().into())
            }
            _ => Err(format!("unknown command plugins.{cmd}")),
        }
    }

    fn change(&self, cmd: &str, a: &Json) -> Res {
        let given = || Ok::<_, String>(Source { manifest: a.str_arg("manifest")?.into(), code: a.str_arg("code")?.into() });
        match cmd {
            // Writes and allows exactly the files the user was shown.
            "install" => {
                let source = given()?;
                let info = manifest::parse(&source.manifest)?;
                let id = info.str_arg("id")?;
                self.write(id, info.str_arg("main")?, &source)?;
                self.approve(id, &source, false).map(|_| id.into())
            }
            "allow" => {
                let (id, source) = (id_arg(a)?, given()?);
                if self.installed(id)?.1 != source {
                    return Err("The plugin's files changed just now. Look at it again.".into());
                }
                self.approve(id, &source, self.flag(id, "dev")).map(|_| Json::Null)
            }
            "set" => {
                let id = id_arg(a)?;
                let flag = |name: &str| a.get(name).as_bool().unwrap_or_else(|| self.flag(id, name));
                self.save_state(id, flag("on"), flag("dev")).map(|_| Json::Null)
            }
            "remove" => {
                let id = id_arg(a)?;
                tool::stop(&job(id));
                let folder = self.plugins.join(id);
                if fs::symlink_metadata(&folder).is_ok() {
                    files::handle("trash", &obj! { "path" => path_text(&folder) })?;
                }
                match fs::remove_dir_all(self.data.join(id)) {
                    Err(e) if e.kind() != ErrorKind::NotFound => Err(e.to_string()),
                    _ => Ok(Json::Null),
                }
            }
            "create" => {
                let (id, name) = (id_arg(a)?, a.str_arg("name")?);
                let source = Source {
                    manifest: EXAMPLE_MANIFEST.replace("\"ID\"", &Json::from(id).to_string()).replace("\"NAME\"", &Json::from(name).to_string()),
                    code: EXAMPLE_CODE.into(),
                };
                manifest::parse(&source.manifest)?;
                let folder = self.plugins.join(id);
                if fs::symlink_metadata(&folder).is_ok() {
                    return Err(format!("There is a plugin with the id {id} already."));
                }
                self.write(id, "main.js", &source)?;
                files::write_atomic(&folder.join("dewim-plugin.d.ts"), TYPES.as_bytes())?;
                self.approve(id, &source, true)?;
                Ok(vec![path_text(&folder.join("plugin.json")), path_text(&folder.join("main.js"))].into())
            }
            "save" => {
                self.on(a)?;
                let (id, key) = (id_arg(a)?, a.str_arg("key")?);
                let mut store = self.store(id)?;
                match a.get("value") {
                    Json::Null => store.0.remove(key),
                    value => store.0.insert(key.into(), value.clone()),
                };
                let text = Json::Obj(store.0).to_string();
                if text.len() > MAX_STORE {
                    return Err("A plugin can keep 1 MB at most.".into());
                }
                files::write_private(&self.data.join(id).join("storage.json"), text.as_bytes()).map(|_| Json::Null)
            }
            _ => unreachable!("only called for the commands above"),
        }
    }

    // ---------- What is installed and allowed ----------

    fn list(&self) -> Vec<Json> {
        let mut ids: Vec<String> = fs::read_dir(&self.plugins).into_iter().flatten().flatten()
            .filter(|e| e.path().is_dir())
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| !n.starts_with('.'))
            .collect();
        ids.sort();
        ids.into_iter().map(|id| match manifest::id(&id).and_then(|id| self.installed(id)) {
            Err(error) => obj! { "id" => id, "error" => error },
            Ok((info, _)) => obj! { "id" => id.as_str(), "info" => info, "state" => self.state(&id), "on" => self.is_on(&id), "dev" => self.flag(&id, "dev") },
        }).collect()
    }

    /// The plugin as it is in its folder now.
    fn installed(&self, id: &str) -> Result<(Json, Source), String> {
        let source = read_source(&self.plugins.join(id))?;
        let info = manifest::parse(&source.manifest)?;
        if info.str_arg("id")? != id {
            return Err(format!("The id in plugin.json is {}, but the folder is called {id}. They have to be the same.", info.str_arg("id")?));
        }
        Ok((info, source))
    }

    /// The files the user allowed.
    fn approved(&self, id: &str) -> Result<Source, String> {
        let file = |name: &str, max| text_file(&self.data.join(id).join(name), max);
        Ok(Source { manifest: file("plugin.json", MAX_MANIFEST)?, code: file("main.js", MAX_CODE)? })
    }

    /// The plugin.json the user allowed.
    fn info(&self, id: &str) -> Res {
        manifest::parse(&text_file(&self.data.join(id).join("plugin.json"), MAX_MANIFEST)?)
    }

    /// "new", "changed" since the user allowed it, or "ok".
    fn state(&self, id: &str) -> &'static str {
        match (self.approved(id), self.installed(id)) {
            (Err(_), _) => "new",
            (Ok(allowed), Ok((_, now))) if allowed == now => "ok",
            _ => "changed",
        }
    }

    fn flag(&self, id: &str, name: &str) -> bool {
        let text = text_file(&self.data.join(id).join("state.json"), MAX_MANIFEST).unwrap_or_default();
        Json::parse(&text).is_ok_and(|s| s.get(name).as_bool() == Some(true))
    }

    fn is_on(&self, id: &str) -> bool {
        self.flag(id, "on")
    }

    fn save_state(&self, id: &str, on: bool, dev: bool) -> Result<(), String> {
        make_dir(&self.data.join(id))?;
        files::write_private(&self.data.join(id).join("state.json"), obj! { "on" => on, "dev" => dev }.to_string().as_bytes())
    }

    fn approve(&self, id: &str, source: &Source, dev: bool) -> Result<(), String> {
        // Off while its files are replaced, so an error halfway leaves nothing allowed.
        self.save_state(id, false, dev)?;
        files::write_private(&self.data.join(id).join("plugin.json"), source.manifest.as_bytes())?;
        files::write_private(&self.data.join(id).join("main.js"), source.code.as_bytes())?;
        self.save_state(id, true, dev)
    }

    fn write(&self, id: &str, main: &str, source: &Source) -> Result<(), String> {
        if source.code.len() as u64 > MAX_CODE || source.manifest.len() as u64 > MAX_MANIFEST {
            return Err("This plugin is too large.".into());
        }
        let folder = self.plugins.join(id);
        make_dir(&folder)?;
        for (name, text) in [("plugin.json", &source.manifest), (main, &source.code)] {
            let file = folder.join(name);
            // The folder, or a file in it, may be a link to where the user works on the plugin.
            if [&folder, &file].iter().any(|p| fs::symlink_metadata(p).is_ok_and(|m| m.is_symlink())) {
                return Err(format!("{} is a link, so Dewim doesn't replace it. Remove that plugin first.", path_text(&folder)));
            }
            files::write_atomic(&file, text.as_bytes())?;
        }
        Ok(())
    }

    // ---------- What a plugin may do ----------

    /// What the user allowed the plugin, which has to be on.
    fn on(&self, a: &Json) -> Res {
        let id = id_arg(a)?;
        if !self.is_on(id) {
            return Err("This plugin is off.".into());
        }
        self.info(id)
    }

    fn need(&self, a: &Json, permission: &str) -> Res {
        let info = self.on(a)?;
        if !has(&info, "permissions", permission) {
            return Err(format!("This needs the permission \"{permission}\" in plugin.json."));
        }
        Ok(info)
    }

    /// A path in the open folder: relative, not through links that lead out, and
    /// neither in .git, whose hooks and config can run programs, nor among Dewim's own files.
    fn inside(&self, a: &Json) -> Result<PathBuf, String> {
        // On Windows some names are no file of their own: a device, or a part of another file.
        let named = |p: &Path| !cfg!(windows) || p.iter().all(|n| n.to_str().is_some_and(manifest::windows_name));
        let given = Path::new(a.str_arg("path")?);
        let refuse = || format!("A plugin can't use {}: only files in the open folder, outside .git.", path_text(given));
        if given.as_os_str().is_empty() || a.str_arg("path")?.contains('\0') || !given.components().all(|c| matches!(c, Component::Normal(_))) || !named(given) {
            return Err(refuse());
        }
        let root = os::canonicalize(a.str_arg("root")?).map_err(|e| e.to_string())?;
        let path = root.join(given);
        let real = match fs::symlink_metadata(&path) {
            Ok(_) => os::canonicalize(&path).map_err(|_| refuse())?,
            Err(_) => {
                let parent = path.parent().and_then(|p| os::canonicalize(p).ok());
                let parent = parent.ok_or_else(|| format!("There is no folder for {}.", path_text(given)))?;
                parent.join(path.file_name().ok_or_else(refuse)?)
            }
        };
        let git = |p: &Path| p.components().any(|c| c.as_os_str().eq_ignore_ascii_case(".git"));
        let own = self.plugins.parent().and_then(|p| os::canonicalize(p).ok()).is_some_and(|own| real.starts_with(own));
        // A link can lead to such a name too.
        if !real.strip_prefix(&root).is_ok_and(named) || real == root || git(&real) || git(given) || own {
            return Err(refuse());
        }
        Ok(real)
    }

    fn run(&self, a: &Json) -> Res {
        let info = self.need(a, "run")?;
        let (program, root) = (a.str_arg("program")?, a.str_arg("root")?);
        if !has(&info, "programs", program) {
            return Err(format!("{program} isn't among the \"programs\" in plugin.json."));
        }
        let args = a.get("args").as_arr().unwrap_or(&[]).iter().map(|v| v.as_str().filter(|s| !s.contains('\0')));
        let args: Vec<&str> = args.collect::<Option<_>>().ok_or("The arguments have to be a list of texts.")?;
        let found = desktop_app::find(&[program]).ok_or_else(|| format!("{program} is not installed."))?;
        let secs = a.get("seconds").as_i64().unwrap_or(30).clamp(1, 300) as u64;
        let input = a.get("input").as_str().unwrap_or("");
        let out = tool::output(os::command(found).args(args).current_dir(root), input.as_bytes(), &job(id_arg(a)?), secs, MAX_OUTPUT)?;
        let text = |b: &[u8]| String::from_utf8_lossy(b).into_owned();
        Ok(obj! { "code" => out.status.code(), "stdout" => text(&out.stdout), "stderr" => text(&out.stderr) })
    }

    fn store(&self, id: &str) -> Result<Store, String> {
        let file = self.data.join(id).join("storage.json");
        if fs::symlink_metadata(&file).is_err() {
            return Ok(Store::default());
        }
        match Json::parse(&text_file(&file, MAX_STORE as u64)?) {
            Ok(Json::Obj(m)) => Ok(Store(m)),
            _ => Err(format!("{} is not valid JSON.", path_text(&file))),
        }
    }
}

#[derive(Default)]
struct Store(std::collections::BTreeMap<String, Json>);

impl Store {
    fn get(&self, key: &str) -> &Json {
        self.0.get(key).unwrap_or(&Json::Null)
    }
    fn keys(&self) -> impl Iterator<Item = &String> {
        self.0.keys()
    }
}

fn job(id: &str) -> String {
    format!("plugin {id}")
}

fn id_arg(a: &Json) -> Result<&str, String> {
    manifest::id(a.str_arg("id")?)
}

fn has(info: &Json, list: &str, item: &str) -> bool {
    info.get(list).as_arr().unwrap_or(&[]).iter().any(|v| v.as_str() == Some(item))
}

fn shown(info: Json, source: Source, before: Option<Json>) -> Json {
    obj! { "info" => info, "manifest" => source.manifest, "code" => source.code, "before" => before }
}

fn make_dir(dir: &Path) -> Result<(), String> {
    fs::create_dir_all(dir).map_err(|e| format!("Could not create {}: {e}", path_text(dir)))
}

fn text_file(path: &Path, max: u64) -> Result<String, String> {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let m = fs::metadata(path).map_err(|e| if e.kind() == ErrorKind::NotFound { format!("{name} is missing.") } else { format!("{name}: {e}") })?;
    // Reading a pipe could wait for ever.
    if !m.is_file() {
        return Err(format!("{name} is not a file."));
    }
    if m.len() > max {
        return Err(format!("{name} is too large."));
    }
    String::from_utf8(fs::read(path).map_err(|e| format!("{name}: {e}"))?).map_err(|_| format!("{name} is not a text file."))
}

fn read_source(folder: &Path) -> Result<Source, String> {
    let manifest = text_file(&folder.join("plugin.json"), MAX_MANIFEST)?;
    let code = text_file(&folder.join(manifest::parse(&manifest)?.str_arg("main")?), MAX_CODE)?;
    Ok(Source { manifest, code })
}

#[cfg(test)]
mod tests;
