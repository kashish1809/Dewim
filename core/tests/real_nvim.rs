//! Edits a file through a real Neovim. Skipped when it isn't installed.

use dewim_core::{dispatch, json::Json, obj, set_emitter};
use std::{fs, process::Command, sync::Mutex, thread::sleep, time::Duration};

static SCREEN: Mutex<String> = Mutex::new(String::new());

#[test]
fn edits_and_saves_a_file() {
    if Command::new("nvim").arg("--version").output().is_err() {
        return eprintln!("skipped: nvim isn't installed");
    }
    set_emitter(|name, v| {
        let mut s = SCREEN.lock().unwrap();
        s.push_str(&format!("{name}:{}\n", v.to_string().chars().take(600).collect::<String>()));
    });
    let dir = std::env::temp_dir().join(format!("dewim-nvim-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    // Empty config, plugin and state folders, so this computer's own init.lua and
    // plugins (an autosave, say) can't change what the keys do.
    let home = std::env::temp_dir().join(format!("dewim-nvim-home-{}", std::process::id()));
    for (var, sub) in [("XDG_CONFIG_HOME", "config"), ("XDG_DATA_HOME", "data"), ("XDG_STATE_HOME", "state")] {
        fs::create_dir_all(home.join(sub)).unwrap();
        std::env::set_var(var, home.join(sub));
    }
    let file = dir.join("it's 100% #1.txt");
    fs::write(&file, "one\n").unwrap();
    let cwd = dir.to_string_lossy().into_owned();
    let step = |cmd: &str, args: Json| match dispatch(cmd, &args) {
        Ok(v) => v,
        Err(e) => panic!("{cmd}: {e}\n{}", tail()),
    };
    step("nvim.start", obj! { "cols" => 80, "rows" => 24, "cwd" => cwd });
    step("nvim.open", obj! { "path" => file.to_string_lossy().into_owned() });
    for keys in ["o", "two <lt>x> é", "<Esc>"] {
        step("nvim.input", obj! { "keys" => keys });
    }
    let unsaved = || step("nvim.unsaved", Json::Null).as_arr().unwrap().len();
    for _ in 0..50 {
        if unsaved() == 1 {
            break;
        }
        sleep(Duration::from_millis(100));
    }
    assert_eq!(unsaved(), 1);
    step("nvim.input", obj! { "keys" => ":w<CR>" });
    for _ in 0..50 {
        if fs::read_to_string(&file).unwrap() == "one\ntwo <x> é\n" {
            let shown = step("nvim.path", Json::Null);
            assert_eq!(shown.as_str().map(|p| fs::canonicalize(p).unwrap()), Some(fs::canonicalize(&file).unwrap()));
            assert_eq!(unsaved(), 0);
            step("nvim.stop", Json::Null);
            fs::remove_dir_all(&dir).unwrap();
            let _ = fs::remove_dir_all(&home);
            return;
        }
        sleep(Duration::from_millis(100));
    }
    panic!("not saved; file is {:?}\n{}", fs::read_to_string(&file), tail());
}

fn tail() -> String {
    let s = SCREEN.lock().unwrap();
    s.lines().rev().take(6).collect::<Vec<_>>().join("\n")
}
