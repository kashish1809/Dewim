//! Talks to `dewim mcp <folder>` as a coding agent does: with a process of its own, over
//! its standard input and output, one JSON-RPC message per line.

use dewim_core::{cli, dispatch, obj, os, Json};
use std::{
    env, fs,
    io::{self, BufRead, BufReader, Write},
    path::Path,
    process::{self, Child, ChildStdin, Stdio},
    sync::mpsc::{self, Receiver},
    thread,
    time::Duration,
};

/// The test harness of the server's process prints something too. This line comes after it.
const START: &str = "-- the server starts --";

/// Not a test by itself: the server for the test below. It has the name of the subcommand,
/// so the arguments that pick it are also those of `dewim mcp <folder>`.
#[test]
fn mcp() {
    if env::var_os("DEWIM_TEST_MCP").is_none() {
        return;
    }
    writeln!(io::stdout(), "\n{START}").unwrap();
    process::exit(cli::start().expect("an exit code, as it needs no window"));
}

struct Agent {
    server: Child,
    input: ChildStdin,
    output: Receiver<String>,
    asked: i64,
}

impl Agent {
    fn start(folder: &Path) -> Agent {
        let mut server = os::command(env::current_exe().unwrap())
            .arg("mcp")
            .arg(folder)
            .arg("--exact")
            .env("DEWIM_TEST_MCP", "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let input = server.stdin.take().unwrap();
        let lines = BufReader::new(server.stdout.take().unwrap()).lines().map_while(Result::ok);
        let (tx, output) = mpsc::channel();
        thread::spawn(move || lines.skip_while(|l| l != START).skip(1).try_for_each(|l| tx.send(l)));
        Agent { server, input, output, asked: 0 }
    }

    fn send(&mut self, message: Json) {
        writeln!(self.input, "{message}").unwrap();
    }

    /// The result of a request. Every line of the server's output has to be an answer.
    fn ask(&mut self, method: &str, params: Json) -> Json {
        self.asked += 1;
        self.send(obj! { "jsonrpc" => "2.0", "id" => self.asked, "method" => method, "params" => params });
        let line = self.output.recv_timeout(Duration::from_secs(20)).unwrap_or_else(|e| panic!("{method}: {e}"));
        let answer = Json::parse(&line).unwrap_or_else(|e| panic!("{method}: {e}: {line}"));
        assert_eq!((answer.get("jsonrpc").as_str(), answer.get("id").as_i64()), (Some("2.0"), Some(self.asked)), "{line}");
        assert!(answer.get("error").is_null(), "{line}");
        answer.get("result").clone()
    }

    /// What a tool says: Ok, or Err when it reports a failure.
    fn tool(&mut self, name: &str, arguments: Json) -> Result<String, String> {
        let result = self.ask("tools/call", obj! { "name" => name, "arguments" => arguments });
        let text = result.get("content").as_arr().unwrap()[0].get("text").as_str().unwrap().to_owned();
        if result.get("isError").as_bool().unwrap() { Err(text) } else { Ok(text) }
    }
}

#[test]
fn mcp_lets_an_agent_read_notes_and_write_only_where_it_may() {
    let dir = env::temp_dir().join(format!("dewim-mcp-client-{}", process::id()));
    let folder = dir.join("notes");
    fs::create_dir_all(folder.join("Projects")).unwrap();
    // The server and the test keep the trusted folders here, away from your own.
    env::set_var("XDG_CONFIG_HOME", dir.join("config"));
    fs::write(dir.join("secret.md"), "The password is swordfish.\n").unwrap();
    fs::write(folder.join("Trip.md"), "# Trip\n\nBuy the tickets, see [[Plan]].\n").unwrap();
    fs::write(folder.join("Projects/Plan.md"), "# Plan\n\nTickets first.\n").unwrap();

    let mut agent = Agent::start(&folder);
    let hello = agent.ask("initialize", obj! {
        "protocolVersion" => "2025-06-18", "capabilities" => obj! {}, "clientInfo" => obj! { "name" => "test", "version" => "1" },
    });
    assert_eq!(hello.get("protocolVersion").as_str(), Some("2025-06-18"));
    assert_eq!(hello.get("serverInfo").get("name").as_str(), Some("dewim"));
    assert!(matches!(hello.get("capabilities").get("tools"), Json::Obj(_)), "{hello}");
    // An answer to this would be taken for the answer to the next request.
    agent.send(obj! { "jsonrpc" => "2.0", "method" => "notifications/initialized" });

    let list = agent.ask("tools/list", obj! {});
    let names: Vec<_> = list.get("tools").as_arr().unwrap().iter().filter_map(|t| t.get("name").as_str()).collect();
    for name in ["search_notes", "read_note", "create_note"] {
        assert!(names.contains(&name), "{name} is missing: {names:?}");
    }

    let found = agent.tool("search_notes", obj! { "query" => "tickets" }).unwrap();
    let mut found: Vec<_> = found.lines().collect();
    found.sort();
    assert_eq!(found, ["Projects/Plan.md:3: Tickets first.", "Trip.md:3: Buy the tickets, see [[Plan]]."]);
    let plan = "Projects/Plan.md\n\n# Plan\n\nTickets first.\n";
    assert_eq!(agent.tool("read_note", obj! { "path" => "Projects/Plan.md" }).unwrap(), plan);
    assert_eq!(agent.tool("read_note", obj! { "link" => "Plan" }).unwrap(), plan);

    for path in ["../secret.md", &os::path_text(&dir.join("secret.md"))] {
        let refused = agent.tool("read_note", obj! { "path" => path }).unwrap_err();
        assert!(refused.contains("outside the folder") && !refused.contains("swordfish"), "{refused}");
    }

    let new = obj! { "path" => "Projects/New.md", "content" => "# New" };
    let refused = agent.tool("create_note", new.clone()).unwrap_err();
    assert!(refused.contains("isn't trusted"), "{refused}");
    assert!(!folder.join("Projects/New.md").exists());

    // Trusting the folder in Dewim counts at once, but only inside it.
    dispatch("trust.set", &obj! { "root" => os::path_text(&folder), "trusted" => true }).unwrap();
    agent.tool("create_note", new).unwrap();
    assert_eq!(fs::read_to_string(folder.join("Projects/New.md")).unwrap(), "# New\n");
    let refused = agent.tool("create_note", obj! { "path" => "../new.md", "content" => "x" }).unwrap_err();
    assert!(refused.contains("outside the folder") && !dir.join("new.md").exists(), "{refused}");

    // It ends when the agent closes its input.
    drop(agent.input);
    assert!(agent.server.wait().unwrap().success());
    fs::remove_dir_all(&dir).unwrap();
}
