//! Live scenarios for the Git-backed storage provider (`sync.git:`):
//! CLI push/pull/migrate/status, `sync: use:`/`connect --use`, conflict
//! copies, `clean_api_keys` gating, and background sync in a live chat.

use crate::ctx::check;
use crate::fixture;
use crate::mock::MockServer;
use crate::scenarios::{run_cli, type_line, wait_until};
use crate::sess::Sess;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, SystemTime};

fn make_remote(tag: &str) -> PathBuf {
    let remote = fixture::root()
        .join("target/live-harness")
        .join(format!("git-remote-{tag}"));
    let _ = std::fs::remove_dir_all(&remote);
    std::fs::create_dir_all(remote.parent().unwrap()).unwrap();
    let out = Command::new("git")
        .args(["init", "--bare", "--quiet"])
        .arg(&remote)
        .current_dir(fixture::root())
        .output()
        .expect("run git init --bare");
    assert!(
        out.status.success(),
        "git init failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    remote
}

fn remote_url(remote: &Path) -> String {
    format!("file://{}", remote.display())
}

fn git_out(remote: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .arg("--git-dir")
        .arg(remote)
        .args(args)
        .current_dir(fixture::root())
        .output()
        .expect("run git");
    assert!(
        out.status.success(),
        "git {:?} failed: {}",
        args,
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn git_show(remote: &Path, path: &str) -> String {
    git_out(remote, &["show", &format!("refs/heads/main:{path}")])
}

fn git_names(remote: &Path) -> String {
    git_out(remote, &["ls-tree", "-r", "--name-only", "refs/heads/main"])
}

fn append_config(cfg: &Path, extra: &str) {
    let mut text = std::fs::read_to_string(cfg.join("config.yaml")).unwrap_or_default();
    if !text.ends_with('\n') {
        text.push('\n');
    }
    text.push_str(extra);
    std::fs::write(cfg.join("config.yaml"), text).unwrap();
}

fn git_config(use_provider: &str, remote: &Path, items: &str, extra: &str) -> String {
    format!(
        "sync:\n  use: {use_provider}\n  git:\n    remote: {}\n    branch: main\n    items: [{items}]\n{extra}",
        remote_url(remote)
    )
}

fn write_config(cfg: &Path, sync_yaml: &str) {
    let base = "chars_per_token: 3.2\n";
    std::fs::write(cfg.join("config.yaml"), format!("{base}{sync_yaml}")).unwrap();
}

fn remove_chat_data(cfg: &Path) {
    for dir in ["characters", "chats", "lorebooks", "persona"] {
        let _ = std::fs::remove_dir_all(cfg.join(dir));
    }
}

fn touch_future(path: &Path) {
    let f = std::fs::OpenOptions::new().write(true).open(path).unwrap();
    f.set_modified(SystemTime::now() + Duration::from_secs(120))
        .unwrap();
}

fn output_text(rc: i32, out: &str, err: &str) -> String {
    format!("rc={rc}\nstdout:\n{out}\nstderr:\n{err}")
}

pub fn sc_git_sync_cli_storage() {
    let remote = make_remote("gitcli");
    // Device A: fixture with an extra character and a marker API file.
    let (xa, ca) = fixture::make_xdg("gitcli-a", 4, None::<fn(&Path)>);
    std::fs::write(
        ca.join("api.yaml"),
        "active: openai\nconnections:\n  - name: openai\n    kind: openai\n    url: http://127.0.0.1:9999/v1\n    api_key: A-ONLY-API\n",
    )
    .unwrap();
    std::fs::write(ca.join("characters/GitOnly.json"), "{\"name\":\"GitOnly\"}").unwrap();
    append_config(
        &ca,
        &git_config(
            "git",
            &remote,
            "chat, system, api, config",
            "    clean_api_keys: true\n",
        ),
    );

    let (rc, out, err) = run_cli(&["git-sync", "--once"], &xa);
    check(
        rc == 0,
        &format!("first git-sync exits 0 ({})", output_text(rc, &out, &err)),
    );
    check(
        out.contains("uploaded") && !out.contains("api.yaml skipped"),
        &format!("first push reports upload ({out:?})"),
    );
    let names = git_names(&remote);
    check(
        names.contains("characters/GitOnly.json")
            && names.contains("chats/Tarpi/Tarpi01.jsonl")
            && names.contains("config.yaml")
            && names.contains("api.yaml"),
        &format!("remote tree has shared files ({names:?})"),
    );
    let api_blob = git_show(&remote, "api.yaml");
    check(
        !api_blob.contains("A-ONLY-API") && api_blob.contains("api_key"),
        &format!("remote api.yaml has cleaned keys ({api_blob:?})"),
    );
    check(
        std::fs::read_to_string(ca.join("api.yaml"))
            .unwrap_or_default()
            .contains("A-ONLY-API"),
        "local API key stays on device A",
    );
    let cfg_blob = git_show(&remote, "config.yaml");
    check(
        cfg_blob.contains("chars_per_token") && !cfg_blob.contains("remote:"),
        "remote config.yaml drops the machine-local sync block",
    );
    let tip1 = git_out(&remote, &["rev-parse", "refs/heads/main"]);

    let (rc, out, err) = run_cli(&["git-sync", "--once"], &xa);
    check(
        rc == 0 && out.contains("already in step"),
        &format!(
            "second identical round is a no-op ({})",
            output_text(rc, &out, &err)
        ),
    );
    check(
        git_out(&remote, &["rev-parse", "refs/heads/main"]) == tip1,
        "no-op round creates no commit",
    );

    let (rc, out, _err) = run_cli(&["git-sync", "--status"], &xa);
    check(
        rc == 0
            && out.contains("git sync status")
            && out.contains("api keys: cleaned (clean_api_keys: true")
            && out.contains("last commit:"),
        &format!("status reports scope, key cleaning and commit ({out:?})"),
    );

    // Device B pulls the files and keeps its own api key + local sync block.
    let (xb, cb) = fixture::make_xdg("gitcli-b", 4, None::<fn(&Path)>);
    std::fs::write(
        cb.join("api.yaml"),
        "active: openai\nconnections:\n  - name: openai\n    kind: openai\n    url: http://127.0.0.1:8080/v1\n    api_key: B-OWN-API\n",
    )
    .unwrap();
    // Make the pre-existing device-B API file older than the remote copy so
    // the initial pull wins and B's own key is merged into the shared URL.
    let f = std::fs::OpenOptions::new()
        .write(true)
        .open(cb.join("api.yaml"))
        .unwrap();
    f.set_modified(SystemTime::now() - Duration::from_secs(3600))
        .unwrap();
    drop(f);
    append_config(
        &cb,
        &git_config(
            "git",
            &remote,
            "chat, system, api, config",
            "    clean_api_keys: true\n",
        ),
    );
    let (rc, out, err) = run_cli(&["git-sync", "--once"], &xb);
    check(
        rc == 0 && out.contains("downloaded"),
        &format!("device B pulls ({})", output_text(rc, &out, &err)),
    );
    let b_api = std::fs::read_to_string(cb.join("api.yaml")).unwrap_or_default();
    check(
        cb.join("characters/GitOnly.json").exists()
            && b_api.contains("B-OWN-API")
            && !b_api.contains("A-ONLY-API")
            && b_api.contains("127.0.0.1:9999/v1"),
        "device B gets shared api config with its own key preserved and no A key",
    );
    check(
        std::fs::read_to_string(cb.join("config.yaml"))
            .unwrap_or_default()
            .contains("use: git")
            && std::fs::read_to_string(cb.join("config.yaml"))
                .unwrap_or_default()
                .contains("remote:"),
        "device B keeps its local sync provider block after pulling config.yaml",
    );

    // One-way --push and --pull.
    std::fs::write(cb.join("characters/B-PUSH.json"), "{\"name\":\"BPush\"}").unwrap();
    let (rc, out, err) = run_cli(&["git-sync", "--push"], &xb);
    check(
        rc == 0 && out.contains("uploaded"),
        &format!(
            "--push uploads local file ({})",
            output_text(rc, &out, &err)
        ),
    );
    check(
        git_names(&remote).contains("characters/B-PUSH.json"),
        "--push landed B-PUSH.json in remote",
    );
    std::fs::write(ca.join("characters/A-PULL.json"), "{\"name\":\"APull\"}").unwrap();
    let (rc, _out, err) = run_cli(&["git-sync", "--push"], &xa);
    check(rc == 0, &format!("A --push exits 0 ({err:?})"));
    let (rc, out, err) = run_cli(&["git-sync", "--pull"], &xb);
    check(
        rc == 0 && out.contains("downloaded"),
        &format!(
            "--pull downloads remote file ({})",
            output_text(rc, &out, &err)
        ),
    );
    check(
        cb.join("characters/A-PULL.json").exists(),
        "--pull delivered A-PULL.json to B",
    );

    // A local delete uploads a remote delete; the other device removes it.
    std::fs::remove_file(cb.join("characters/A-PULL.json")).unwrap();
    let (rc, out, err) = run_cli(&["git-sync", "--push"], &xb);
    check(
        rc == 0 && out.contains("deleted"),
        &format!(
            "--push reports a deletion ({})",
            output_text(rc, &out, &err)
        ),
    );
    check(
        !git_names(&remote).contains("characters/A-PULL.json"),
        "--push removed the deleted file from remote",
    );
    let (rc, out, err) = run_cli(&["git-sync", "--pull"], &xa);
    check(
        rc == 0 && out.contains("deleted") && !ca.join("characters/A-PULL.json").exists(),
        &format!(
            "--pull removed the remotely deleted file ({})",
            output_text(rc, &out, &err)
        ),
    );

    // Migrate on a fresh device: downloads files, exits, no chat screen.
    let (xm, cm) = fixture::make_xdg("gitcli-m", 4, None::<fn(&Path)>);
    write_config(
        &cm,
        &git_config(
            "server",
            &remote,
            "chat, system, config",
            "  server:\n    serve_url: 127.0.0.1:1\n",
        ),
    );
    let (rc, out, err) = run_cli(&["connect", "--use", "git", "--migrate"], &xm);
    check(
        rc == 0 && out.contains("migrated:"),
        &format!(
            "connect --use git --migrate downloads and exits ({})",
            output_text(rc, &out, &err)
        ),
    );
    check(
        cm.join("characters/GitOnly.json").exists(),
        "migrate wrote remote shared files",
    );
}

/// `command_hist` sync item: command_history travels through Git only when
/// listed, and both devices see each other's entries.
pub fn sc_git_sync_command_history() {
    let remote = make_remote("githist");
    let (xa, ca) = fixture::make_xdg("githist-a", 2, None::<fn(&Path)>);
    std::fs::write(ca.join("command_history"), "/help\nfrom-device-a\n").unwrap();
    append_config(
        &ca,
        &git_config("git", &remote, "command_hist", "    clean_api_keys: true\n"),
    );
    let (rc, out, err) = run_cli(&["git-sync", "--once"], &xa);
    check(
        rc == 0 && out.contains("uploaded"),
        &format!(
            "device A pushes command_history with command_hist item ({})",
            output_text(rc, &out, &err)
        ),
    );
    check(
        git_names(&remote).contains("command_history"),
        "remote tree contains command_history",
    );
    check(
        git_show(&remote, "command_history").contains("from-device-a"),
        "remote command_history carries A's entry",
    );
    let (rc, out, _err) = run_cli(&["git-sync", "--status"], &xa);
    check(
        rc == 0 && out.contains("items: command_hist"),
        &format!("status lists command_hist ({out:?})"),
    );

    let (xb, cb) = fixture::make_xdg("githist-b", 2, None::<fn(&Path)>);
    append_config(
        &cb,
        &git_config("git", &remote, "command_hist", "    clean_api_keys: true\n"),
    );
    let (rc, out, err) = run_cli(&["git-sync", "--once"], &xb);
    check(
        rc == 0 && out.contains("downloaded"),
        &format!(
            "device B pulls command_history ({})",
            output_text(rc, &out, &err)
        ),
    );
    let b_hist = std::fs::read_to_string(cb.join("command_history")).unwrap_or_default();
    check(
        b_hist.contains("from-device-a"),
        &format!("device B got A's command history ({b_hist:?})"),
    );

    std::fs::write(
        cb.join("command_history"),
        "/help\nfrom-device-a\nfrom-device-b\n",
    )
    .unwrap();
    let (rc, out, err) = run_cli(&["git-sync", "--push"], &xb);
    check(
        rc == 0 && out.contains("uploaded"),
        &format!(
            "device B pushes its history entry ({})",
            output_text(rc, &out, &err)
        ),
    );
    let (rc, out, err) = run_cli(&["git-sync", "--pull"], &xa);
    check(
        rc == 0 && out.contains("downloaded"),
        &format!(
            "device A pulls B's history entry ({})",
            output_text(rc, &out, &err)
        ),
    );
    let a_hist = std::fs::read_to_string(ca.join("command_history")).unwrap_or_default();
    check(
        a_hist.contains("from-device-b"),
        &format!("device A sees B's command history ({a_hist:?})"),
    );
}

pub fn sc_git_sync_conflicts_and_api_optin() {
    let remote = make_remote("gitconflict");
    let (xa, ca) = fixture::make_xdg("gitconf-a", 4, None::<fn(&Path)>);
    write_config(
        &ca,
        &git_config(
            "git",
            &remote,
            "chat, system, api",
            "    clean_api_keys: true\n",
        ),
    );
    let (rc, _out, err) = run_cli(&["git-sync", "--once"], &xa);
    check(rc == 0, &format!("A initial push ({err:?})"));
    let (xb, cb) = fixture::make_xdg("gitconf-b", 4, None::<fn(&Path)>);
    remove_chat_data(&cb);
    write_config(
        &cb,
        &git_config(
            "git",
            &remote,
            "chat, system, api",
            "    clean_api_keys: true\n",
        ),
    );
    let (rc, _out, err) = run_cli(&["git-sync", "--once"], &xb);
    check(rc == 0, &format!("B initial pull ({err:?})"));
    let chat_a = ca.join("chats/Tarpi/Tarpi01.jsonl");
    let chat_b = cb.join("chats/Tarpi/Tarpi01.jsonl");
    check(
        chat_b.exists(),
        "B received the chat from the remote repository",
    );

    // A pushes one version, then B edits the same file with a newer mtime.
    std::fs::write(
        &chat_a,
        "{\"user_name\":\"User\",\"character_name\":\"Tarpi\",\"chat_metadata\":{}}\n\
         {\"name\":\"Tarpi\",\"is_user\":false,\"is_system\":false,\"send_date\":\"2026-11-01T21:12:00\",\"mes\":\"A-CONFLICT-VERSION\",\"extra\":{}}\n",
    )
    .unwrap();
    let (rc, _out, err) = run_cli(&["git-sync", "--push"], &xa);
    check(rc == 0, &format!("A conflict-side push ({err:?})"));
    std::fs::write(
        &chat_b,
        "{\"user_name\":\"User\",\"character_name\":\"Tarpi\",\"chat_metadata\":{}}\n\
         {\"name\":\"Tarpi\",\"is_user\":false,\"is_system\":false,\"send_date\":\"2026-11-01T21:12:00\",\"mes\":\"B-CONFLICT-VERSION\",\"extra\":{}}\n",
    )
    .unwrap();
    touch_future(&chat_b);
    let (rc, out, err) = run_cli(&["git-sync", "--once"], &xb);
    check(
        rc == 0 && out.contains("changed on both sides"),
        &format!(
            "B conflict round reports conflict ({})",
            output_text(rc, &out, &err)
        ),
    );
    let conflict_found = std::fs::read_dir(cb.join("chats/Tarpi"))
        .unwrap()
        .flatten()
        .any(|e| e.file_name().to_string_lossy().contains(".conflict-"));
    check(
        conflict_found,
        "B kept the losing version as a conflict copy",
    );
    check(
        std::fs::read_to_string(&chat_b)
            .unwrap_or_default()
            .contains("B-CONFLICT-VERSION")
            && git_show(&remote, "chats/Tarpi/Tarpi01.jsonl").contains("B-CONFLICT-VERSION"),
        "newer local version won and was pushed",
    );
    let (rc, _out, err) = run_cli(&["git-sync", "--once"], &xa);
    check(rc == 0, &format!("A pulls winning version ({err:?})"));
    check(
        std::fs::read_to_string(&chat_a)
            .unwrap_or_default()
            .contains("B-CONFLICT-VERSION"),
        "A converged to the winning remote version",
    );

    // clean_api_keys false (explicit risky opt-out) uploads raw API keys; a
    // device with clean_api_keys true strips the incoming key, keeps its own,
    // and its next round pushes the cleaned copy back to the repository.
    let a_api = "active: openai\nconnections:\n  - name: openai\n    kind: openai\n    url: http://127.0.0.1:8080/v1\n    api_key: A-UPLOADED-KEY\n";
    std::fs::write(ca.join("api.yaml"), a_api).unwrap();
    write_config(
        &ca,
        &git_config(
            "git",
            &remote,
            "chat, system, api",
            "    clean_api_keys: false\n",
        ),
    );
    let (rc, out, err) = run_cli(&["git-sync", "--once"], &xa);
    check(
        rc == 0 && out.contains("uploaded") && out.contains("clean_api_keys is false"),
        &format!(
            "clean_api_keys false uploads and warns ({})",
            output_text(rc, &out, &err)
        ),
    );
    check(
        git_show(&remote, "api.yaml").contains("A-UPLOADED-KEY"),
        "remote contains raw API key only after explicit clean_api_keys: false",
    );
    let b_api = "active: openai\nconnections:\n  - name: openai\n    kind: openai\n    url: http://127.0.0.1:8080/v1\n    api_key: B-OWN-API\n";
    std::fs::write(cb.join("api.yaml"), b_api).unwrap();
    let (rc, _out, err) = run_cli(&["git-sync", "--once"], &xb);
    check(rc == 0, &format!("B clean round exits 0 ({err:?})"));
    let b_after = std::fs::read_to_string(cb.join("api.yaml")).unwrap_or_default();
    check(
        b_after.contains("B-OWN-API") && !b_after.contains("A-UPLOADED-KEY"),
        "B with clean_api_keys true keeps its own key and drops the raw remote key",
    );
    let (rc, _out, err) = run_cli(&["git-sync", "--once"], &xb);
    check(rc == 0, &format!("B cleanup push exits 0 ({err:?})"));
    check(
        !git_show(&remote, "api.yaml").contains("A-UPLOADED-KEY"),
        "B pushed the cleaned api.yaml back to the repository",
    );

    // Toggling clean_api_keys on the same unchanged local API file must
    // rehash its cached blob instead of reusing the previous mode's OID.
    write_config(
        &cb,
        &git_config(
            "git",
            &remote,
            "chat, system, api",
            "    clean_api_keys: false\n",
        ),
    );
    let (rc, out, err) = run_cli(&["git-sync", "--once"], &xb);
    check(
        rc == 0 && out.contains("uploaded") && out.contains("clean_api_keys is false"),
        &format!(
            "toggling clean_api_keys false pushes raw keys ({})",
            output_text(rc, &out, &err)
        ),
    );
    check(
        git_show(&remote, "api.yaml").contains("B-OWN-API"),
        "toggled raw mode uploaded B's key",
    );
    write_config(
        &cb,
        &git_config(
            "git",
            &remote,
            "chat, system, api",
            "    clean_api_keys: true\n",
        ),
    );
    let (rc, out, err) = run_cli(&["git-sync", "--once"], &xb);
    check(
        rc == 0 && out.contains("uploaded"),
        &format!(
            "toggling clean_api_keys true pushes cleaned again ({})",
            output_text(rc, &out, &err)
        ),
    );
    check(
        !git_show(&remote, "api.yaml").contains("B-OWN-API"),
        "toggled clean mode removed the raw key from the repository again",
    );
}

pub fn sc_git_connect_use_selector() {
    let remote = make_remote("gituse");
    let (xa, ca) = fixture::make_xdg("gituse-a", 4, None::<fn(&Path)>);
    write_config(
        &ca,
        &git_config(
            "git",
            &remote,
            "chat, system, api",
            "    clean_api_keys: true\n",
        ),
    );
    let (rc, _out, err) = run_cli(&["git-sync", "--once"], &xa);
    check(rc == 0, &format!("A push for connect test ({err:?})"));

    // sync.use: git selects the Git provider for plain `tarpi connect`.
    let (xb, cb) = fixture::make_xdg("gituse-b", 4, None::<fn(&Path)>);
    remove_chat_data(&cb);
    write_config(
        &cb,
        &format!(
            "sync:\n  use: git\n  server:\n    serve_url: 127.0.0.1:1\n  git:\n    remote: {}\n    branch: main\n    items: [chat, system]\n",
            remote_url(&remote)
        ),
    );
    let s = Sess::start(&xb, &["connect"], (100, 30));
    check(
        s.wait_for("Tarpi", "connect uses git picker"),
        "plain `tarpi connect` followed sync.use: git and pulled characters",
    );
    check(
        cb.join("characters/Tarpi.json").exists(),
        "connect --use git pulled data into local config before opening",
    );
    s.key("Enter");
    check(
        s.wait_for("She ladles broth", "git chat greeting"),
        "picking Tarpi opens the synced chat from the Git repository",
    );
    type_line(&s, "/quit");
    check(
        s.wait_exit(Duration::from_secs(6)) == Some(0),
        "git connect session quits cleanly",
    );
    s.stop();

    // sync.use: server, but --use git overrides for this run.
    let (xc, cc) = fixture::make_xdg("gituse-c", 4, None::<fn(&Path)>);
    remove_chat_data(&cc);
    write_config(
        &cc,
        &format!(
            "sync:\n  use: server\n  server:\n    serve_url: 127.0.0.1:1\n  git:\n    remote: {}\n    branch: main\n    items: [chat, system]\n",
            remote_url(&remote)
        ),
    );
    let s = Sess::start(&xc, &["connect", "--use", "git"], (100, 30));
    check(
        s.wait_for("Tarpi", "--use git override picker"),
        "connect --use git overrides sync.use: server",
    );
    s.key("Esc");
    check(
        s.wait_exit(Duration::from_secs(5)) == Some(0),
        "Esc in picker quits the override session",
    );
    s.stop();
    check(
        cc.join("characters/Tarpi.json").exists(),
        "--use git override pulled the repository data",
    );

    // --use server still tries the TCP server provider (refused here).
    let (rc, out, err) = run_cli(&["connect", "--use", "server"], &xc);
    check(
        rc != 0 && (out.contains("127.0.0.1:1") || err.contains("127.0.0.1:1")),
        &format!(
            "--use server still selects the server provider ({})",
            output_text(rc, &out, &err)
        ),
    );
    let (rc, _out, err) = run_cli(&["connect", "--use", "bogus"], &xc);
    check(
        rc == 2 && err.contains("invalid value"),
        &format!("connect --use rejects unknown provider with rc=2 ({err:?})"),
    );
}

pub fn sc_git_sync_live_chat() {
    let remote = make_remote("gitlive");
    let (xa, ca) = fixture::make_xdg("gitlive-a", 4, None::<fn(&Path)>);
    write_config(
        &ca,
        &git_config("git", &remote, "chat, system", "    clean_api_keys: true\n"),
    );
    let (rc, _out, err) = run_cli(&["git-sync", "--once"], &xa);
    check(rc == 0, &format!("A pushes seed data ({err:?})"));

    let mock = MockServer::start("llamacpp", 10);
    mock.set_scripted(vec!["Git live reply.".into()]);
    let (xb, cb) = fixture::make_xdg("gitlive-b", 4, None::<fn(&Path)>);
    fixture::write_api(&cb, "llamacpp", mock.port(), "", None, "");
    remove_chat_data(&cb);
    write_config(
        &cb,
        &git_config("git", &remote, "chat, system", "    clean_api_keys: true\n"),
    );
    let s = Sess::start(&xb, &["Tarpi", "Tarpi01"], (100, 30));
    check(
        s.wait_for("She ladles broth", "auto git startup pull"),
        "plain tarpi session syncs at startup and opens the pulled chat",
    );
    check(
        cb.join("characters/Tarpi.json").exists(),
        "startup git sync pulled characters into local data",
    );
    type_line(&s, "hello git live");
    check(
        s.wait_for("Git live reply.", "git live reply"),
        "chat works while the git background session is active",
    );
    // A local file change while the chat is open is picked up by the background session.
    std::fs::write(
        cb.join("characters/Background.json"),
        "{\"name\":\"Background\"}",
    )
    .unwrap();
    check(
        wait_until(Duration::from_secs(15), || {
            git_names(&remote).contains("characters/Background.json")
        }),
        "background git session pushes a local file change while the chat runs",
    );
    type_line(&s, "/quit");
    check(
        s.wait_exit(Duration::from_secs(8)) == Some(0),
        "live git-synced chat quits cleanly",
    );
    s.stop();
    check(
        wait_until(Duration::from_secs(15), || {
            git_show(&remote, "chats/Tarpi/Tarpi01.jsonl").contains("hello git live")
        }),
        "quit-time git sync pushed the updated chat to the repository",
    );
}

fn start_server(xdg: &Path, port: u16) -> std::process::Child {
    let proc = Command::new(fixture::binary())
        .args(["serve", "--local", "--port", &port.to_string()])
        .current_dir(fixture::root())
        .env("XDG_CONFIG_HOME", xdg)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .expect("spawn tarpi serve");
    // Give the listener a moment to bind.
    std::thread::sleep(Duration::from_millis(250));
    proc
}

/// Both sync providers configured at once: `tarpi connect` (server provider)
/// opens the server copy while the Git provider also syncs that same copy;
/// the shared round lock serializes them and edits propagate to both.
pub fn sc_git_sync_alongside_server() {
    let remote = make_remote("gitalong");
    let (server_xdg, server_cfg) = fixture::make_xdg("gitalong-server", 4, None::<fn(&Path)>);
    std::fs::write(
        server_cfg.join("config.yaml"),
        "sync:\n  server:\n    serve_trust_all: true\n    encrypted: false\n    items: [chat]\n",
    )
    .unwrap();
    let port = crate::scenarios::free_port(true);
    let mut server = start_server(&server_xdg, port);

    let (client_xdg, client_cfg) = fixture::make_xdg("gitalong-client", 4, None::<fn(&Path)>);
    remove_chat_data(&client_cfg);
    write_config(
        &client_cfg,
        &format!(
            "sync:\n  use: server\n  server:\n    serve_url: 127.0.0.1:{port}\n    serve_trust_all: true\n    encrypted: false\n  git:\n    remote: {}\n    branch: main\n    items: [chat, system]\n",
            remote_url(&remote)
        ),
    );
    let s = Sess::start(&client_xdg, &["connect"], (100, 30));
    check(
        s.wait_for("Tarpi", "alongside server picker"),
        "connect opens the server provider's synced picker",
    );
    check(
        wait_until(Duration::from_secs(15), || {
            git_names(&remote).contains("characters/Tarpi.json")
        }),
        "Git provider also syncs the server copy alongside serve/connect",
    );
    // A change made in the connected copy is carried by both providers.
    let copy_root = client_cfg.join("remote").join(format!("127.0.0.1-{port}"));
    std::fs::create_dir_all(copy_root.join("characters")).unwrap();
    std::fs::write(
        copy_root.join("characters/Alongside.json"),
        "{\"name\":\"Alongside\"}",
    )
    .unwrap();
    check(
        wait_until(Duration::from_secs(15), || {
            server_cfg.join("characters/Alongside.json").exists()
        }),
        "server provider uploads the new copy file to tarpi serve",
    );
    check(
        wait_until(Duration::from_secs(15), || {
            git_names(&remote).contains("characters/Alongside.json")
        }),
        "Git provider commits and pushes the same new file",
    );
    s.key("Esc");
    check(
        s.wait_exit(Duration::from_secs(6)) == Some(0),
        "combined provider session quits cleanly",
    );
    s.stop();
    let _ = server.kill();
    let _ = server.wait();
}

/// A previously-synced device defers its first round to the background
/// (startup opens on the local copy, the pull still lands), a fresh device
/// still pulls before opening, and `tarpi -l` exits without syncing at all.
pub fn sc_git_deferred_startup() {
    let remote = make_remote("gitdefer");
    let (xa, ca) = fixture::make_xdg("gitdefer-a", 4, None::<fn(&Path)>);
    write_config(
        &ca,
        &git_config("git", &remote, "chat, system", "    clean_api_keys: true\n"),
    );
    let (rc, _out, err) = run_cli(&["git-sync", "--once"], &xa);
    check(rc == 0, &format!("A pushes seed data ({err:?})"));

    // `tarpi -l` on a fresh device: lists without starting git sync at all
    // (no cache repo is created).
    let (xc, cc) = fixture::make_xdg("gitdefer-c", 4, None::<fn(&Path)>);
    write_config(
        &cc,
        &git_config("git", &remote, "chat, system", "    clean_api_keys: true\n"),
    );
    let (rc, out, err) = run_cli(&["-l"], &xc);
    check(
        rc == 0 && out.contains("Tarpi"),
        &format!("-l lists characters ({})", output_text(rc, &out, &err)),
    );
    check(
        !cc.join("remote/git").exists(),
        "-l does not start git sync (no cache created)",
    );

    // B's first launch is a fresh device: it must pull before opening.
    let mock = MockServer::start("llamacpp", 10);
    let (xb, cb) = fixture::make_xdg("gitdefer-b", 4, None::<fn(&Path)>);
    fixture::write_api(&cb, "llamacpp", mock.port(), "", None, "");
    remove_chat_data(&cb);
    write_config(
        &cb,
        &git_config("git", &remote, "chat, system", "    clean_api_keys: true\n"),
    );
    let s = Sess::start(&xb, &["Tarpi", "Tarpi01"], (100, 30));
    check(
        s.wait_for("She ladles broth", "first launch pull"),
        "fresh device pulls before opening its chat",
    );
    type_line(&s, "/quit");
    check(
        s.wait_exit(Duration::from_secs(8)) == Some(0),
        "first launch quits cleanly",
    );
    s.stop();

    // A pushes a new character; B's next launch opens on its local copy
    // and the background first round pulls the new file in.
    std::fs::write(
        ca.join("characters/Background.json"),
        "{\"name\":\"Background\"}",
    )
    .unwrap();
    let (rc, _out, err) = run_cli(&["git-sync", "--once"], &xa);
    check(rc == 0, &format!("A pushes the new character ({err:?})"));
    let s = Sess::start(&xb, &["Tarpi", "Tarpi01"], (100, 30));
    check(
        s.wait_for("She ladles broth", "deferred startup opens"),
        "previously-synced device opens on its local copy",
    );
    check(
        wait_until(Duration::from_secs(15), || {
            cb.join("characters/Background.json").exists()
        }),
        "background first round pulled the new character",
    );
    type_line(&s, "/quit");
    check(
        s.wait_exit(Duration::from_secs(8)) == Some(0),
        "deferred-session quit exits cleanly and promptly",
    );
    s.stop();
}

pub fn registry() -> Vec<(&'static str, crate::ScenarioFn)> {
    vec![
        ("git_sync_cli_storage", sc_git_sync_cli_storage),
        ("git_sync_command_history", sc_git_sync_command_history),
        (
            "git_sync_conflicts_and_api_optin",
            sc_git_sync_conflicts_and_api_optin,
        ),
        ("git_connect_use_selector", sc_git_connect_use_selector),
        ("git_sync_live_chat", sc_git_sync_live_chat),
        ("git_deferred_startup", sc_git_deferred_startup),
        ("git_sync_alongside_server", sc_git_sync_alongside_server),
    ]
}
