//! The real binary, talking to a fake `ssh` that is first in PATH.
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::{Command, Output};

const BIN: &str = env!("CARGO_BIN_EXE_deckctl");
const CONFIG: &str = "schema = 1\ndefault_host = \"deck\"\n[host.deck]\nssh = \"deck\"\nbinary = \"/opt/deckctl\"\n\
    [host.deck.wake]\nmethod = \"wifi\"\nmac = \"02:00:00:00:00:01\"\nnetwork = \"192.0.2.0/24\"\ntimeout_seconds = 5\n\
    [server.world]\nkind = \"command\"\nhost = \"deck\"\nunit = \"world.service\"\n";

struct Mac {
    temp: tempfile::TempDir,
}

impl Mac {
    /// `ssh` is a shell script. Requests it receives are appended to `requests`.
    fn new(ssh: &str) -> Self {
        let mac = Self { temp: tempfile::tempdir().unwrap() };
        let script = format!("#!/bin/bash\nrequests={}\nBIN={BIN}\n{ssh}\n", mac.path("requests").display());
        std::fs::create_dir(mac.path("bin")).unwrap();
        std::fs::write(mac.path("bin/ssh"), script).unwrap();
        std::fs::set_permissions(mac.path("bin/ssh"), PermissionsExt::from_mode(0o755)).unwrap();
        std::fs::write(mac.path("config.toml"), CONFIG).unwrap();
        mac
    }

    fn path(&self, name: &str) -> PathBuf {
        self.temp.path().join(name)
    }

    fn run(&self, args: &[&str]) -> Output {
        Command::new(BIN)
            .args(args)
            .env_clear()
            .env("PATH", format!("{}:/usr/bin:/bin:/usr/sbin:/sbin", self.path("bin").display()))
            .env("HOME", self.temp.path())
            .env("DECKCTL_CONFIG", self.path("config.toml"))
            .output()
            .unwrap()
    }

    fn requests(&self) -> Vec<serde_json::Value> {
        let text = std::fs::read_to_string(self.path("requests")).unwrap_or_default();
        text.lines().map(|line| serde_json::from_str(line).unwrap()).collect()
    }
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

fn json(output: &Output) -> serde_json::Value {
    serde_json::from_slice(&output.stdout).unwrap_or_else(|e| panic!("{e}: {output:?}"))
}

const ASLEEP: &str = "echo 'ssh: connect to host deck port 22: Operation timed out' >&2; exit 255";
const REAL_HELPER: &str = "tee -a $requests | $BIN internal rpc";
const JOB: &str = r#"{"id":"0123456789ab","action":{"action":"headless"},"status":"STATUS","created_at":1,"finished_at":null,"result":null,"error":null}"#;

#[test]
fn status_travels_through_ssh_and_prints_one_json_document() {
    let mac = Mac::new(REAL_HELPER);
    let output = mac.run(&["status", "--json"]);
    assert!(output.status.success(), "{}", stderr(&output));
    let value = json(&output);
    assert_eq!((&value["schema"], &value["ok"]), (&1.into(), &true.into()));
    assert!(value["data"]["snapshot"]["identity"].is_object());
    assert_eq!(mac.requests()[0]["request"]["op"], "status");
}

#[test]
fn a_failed_wake_requests_nothing() {
    // Unreachable, and this Mac is not on the configured home network, so no packet can be sent.
    let mac = Mac::new(ASLEEP);
    let output = mac.run(&["host", "world", "--wake", "--json"]);
    assert!(!output.status.success());
    assert_eq!(json(&output)["ok"], false);
    assert!(mac.requests().is_empty(), "no server start and no public route may follow a failed wake");
}

#[test]
fn a_changed_host_key_stops_everything() {
    let mac = Mac::new("echo 'WARNING: REMOTE HOST IDENTIFICATION HAS CHANGED!' >&2; exit 255");
    for args in [&["wake"][..], &["host", "world", "--wake"], &["status"]] {
        let output = mac.run(args);
        assert_eq!(output.status.code(), Some(5), "{args:?}");
        assert!(stderr(&output).contains("host key"), "{args:?}");
    }
}

#[test]
fn a_dry_run_submits_nothing() {
    let mac = Mac::new(REAL_HELPER);
    for args in [&["headless", "--dry-run"][..], &["down", "--dry-run"], &["server", "stop", "world", "--dry-run"]] {
        assert!(mac.run(args).status.success(), "{args:?}");
    }
    // Commands without a preview refuse instead of acting.
    assert!(!mac.run(&["display", "on", "--dry-run"]).status.success());
    assert!(mac.requests().iter().all(|r| r["request"]["op"] != "submit"));
}

#[test]
fn a_lost_answer_repeats_the_same_request_id() {
    // The first submit reaches the Deck, but the connection dies before the answer.
    let mac = Mac::new(&format!(
        "read -r line; echo \"$line\" >> $requests\n\
         [ $(wc -l < $requests) = 1 ] && exit 0\n\
         echo '{{\"frame\":\"done\",\"data\":{}}}'",
        JOB.replace("STATUS", "queued")
    ));
    let output = mac.run(&["headless", "--detach"]);
    assert!(output.status.success(), "{}", stderr(&output));
    let requests = mac.requests();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0], requests[1]);
}

#[test]
fn a_disconnect_while_following_explains_how_to_reattach() {
    let mac = Mac::new(&format!(
        "read -r line; echo \"$line\" >> $requests\n\
         case $line in *submit*) echo '{{\"frame\":\"done\",\"data\":{}}}' ;;\n\
         *) echo '{{\"frame\":\"event\",\"event\":{{\"at\":1,\"level\":\"info\",\"message\":\"starting\"}}}}'\n\
            echo 'client_loop: Operation timed out' >&2; exit 255 ;; esac",
        JOB.replace("STATUS", "running")
    ));
    let output = mac.run(&["headless"]);
    assert_eq!(output.status.code(), Some(4));
    let text = stderr(&output);
    assert!(text.contains("starting") && text.contains("deckctl logs --follow 0123456789ab"), "{text}");
}

#[test]
fn init_is_repeatable_and_errors_have_stable_exit_codes() {
    let mac = Mac::new(ASLEEP);
    std::fs::remove_file(mac.path("config.toml")).unwrap();
    assert_eq!(mac.run(&["status"]).status.code(), Some(3), "no config");
    assert!(mac.run(&["init"]).status.success());
    let first = std::fs::read(mac.path("config.toml")).unwrap();
    assert!(mac.run(&["init"]).status.success());
    assert_eq!(std::fs::read(mac.path("config.toml")).unwrap(), first);
    assert_eq!(mac.run(&["nonsense"]).status.code(), Some(2));
}

/// Answers the request like a Deck with Podman and accepts the forwarded socket.
const PODMAN: &str = r#"case "$*" in *"-O forward"*) echo "$*" >> "${requests%requests}forwards"; exit 0 ;; esac
read -r line; echo "$line" >> $requests; echo '{"frame":"done","data":"/run/user/1000/podman/podman.sock"}'"#;

fn fake_docker(mac: &Mac) {
    let script =
        "#!/bin/bash\necho \"$DOCKER_HOST|$DOCKER_BUILDKIT|$DOCKER_CONTEXT\"\nprintf '%s\\n' \"$@\"\nexit 42\n";
    std::fs::write(mac.path("bin/docker"), script).unwrap();
    std::fs::set_permissions(mac.path("bin/docker"), PermissionsExt::from_mode(0o755)).unwrap();
}

#[test]
fn docker_gets_its_arguments_untouched_and_keeps_its_exit_code() {
    let mac = Mac::new(PODMAN);
    fake_docker(&mac);
    let output = mac.run(&["docker", "run", "--rm", "-e", "A=b c", "alpine", "sh", "-c", "echo $HOME; exit", "--help"]);
    assert_eq!(output.status.code(), Some(42), "{}", stderr(&output));
    let text = String::from_utf8(output.stdout).unwrap();
    let mut lines = text.lines();
    let socket = mac.path(".local/state/deckctl/ssh/docker-deck.sock");
    assert_eq!(lines.next().unwrap(), format!("unix://{}|0|", socket.display()));
    let args: Vec<_> = lines.collect();
    assert_eq!(args, ["run", "--rm", "-e", "A=b c", "alpine", "sh", "-c", "echo $HOME; exit", "--help"]);
    let forward = std::fs::read_to_string(mac.path("forwards")).unwrap();
    assert!(
        forward.contains(&format!("-L {}:/run/user/1000/podman/podman.sock -- deck", socket.display())),
        "{forward}"
    );
}

#[test]
fn docker_never_falls_back_to_another_engine() {
    for ssh in [ASLEEP, "read -r line; echo '{\"frame\":\"done\",\"data\":\"/run/x; id\"}'"] {
        let mac = Mac::new(ssh);
        fake_docker(&mac);
        let output = mac.run(&["docker", "rm", "-f", "web"]);
        assert!(output.stdout.is_empty() && !output.status.success(), "{output:?}");
    }
    let mac = Mac::new(PODMAN);
    fake_docker(&mac);
    for args in [&["--dry-run", "docker", "rm", "-f", "web"][..], &["--dry-run", "ssh", "--", "true"]] {
        assert_eq!(mac.run(args).status.code(), Some(2));
    }
    assert!(mac.requests().is_empty());
}

#[test]
fn docker_missing_on_the_mac_is_explained() {
    let output = Mac::new(PODMAN).run(&["docker", "ps"]);
    assert_eq!(output.status.code(), Some(7));
    assert!(stderr(&output).contains("brew install docker"));
}

#[test]
fn completions_know_the_commands() {
    let output = Mac::new(ASLEEP).run(&["completions", "zsh"]);
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(text.starts_with("#compdef deckctl") && text.contains("headless"));
}

#[test]
fn a_wake_relay_outside_the_home_network_sends_nothing() {
    let output = Mac::new(ASLEEP).run(&["internal", "wake-relay"]);
    assert_eq!(output.status.code(), Some(7), "{}", stderr(&output));
}

#[test]
fn net_setup_explains_the_gateway_without_touching_it() {
    let mac = Mac::new(REAL_HELPER);
    let config = CONFIG.replace("binary =", "gateway = \"deckctl-gw@203.0.113.1\"\nbinary =");
    std::fs::write(mac.path("config.toml"), config).unwrap();
    assert!(!mac.run(&["net", "setup", "--dry-run"]).status.success(), "creates a key, so it has no dry run");
    assert!(!mac.path(".ssh/deckctl_gateway").exists());
}
