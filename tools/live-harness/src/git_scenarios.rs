//! Live scenarios for the Git-backed storage provider (`sync.git:`):
//! CLI push/pull/migrate/status, `sync: use:`/`connect --use`, conflict
//! copies, `clean_api_keys` gating, and background sync in a live chat.

use crate::ctx::check;
use crate::fixture;
use crate::mock::MockServer;
use crate::scenarios::{run_cli, type_line, wait_until};
use crate::sess::Sess;
use serde_json::Value;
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
    ensure_repo_item_settings(remote, items);
    format!(
        "sync:\n  use: {use_provider}\n  git:\n    remote: {}\n    branch: main\n{extra}",
        remote_url(remote)
    )
}

/// Seed `.item-settings` in a fresh test repository (the CLI test uses
/// `git-sync --set-items` directly instead).
fn ensure_repo_item_settings(remote: &Path, items: &str) {
    let has = |r: &str| {
        Command::new("git")
            .arg("--git-dir")
            .arg(remote)
            .args(["rev-parse", "--verify", "--quiet", r])
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false)
    };
    if has("refs/heads/main") {
        return;
    }
    let seed = remote.with_extension("items-seed");
    let _ = std::fs::remove_dir_all(&seed);
    std::fs::create_dir_all(&seed).unwrap();
    let run = |args: &[&str]| {
        let out = Command::new("git")
            .args(args)
            .current_dir(&seed)
            .env("GIT_AUTHOR_NAME", "test")
            .env("GIT_AUTHOR_EMAIL", "test@example.com")
            .env("GIT_COMMITTER_NAME", "test")
            .env("GIT_COMMITTER_EMAIL", "test@example.com")
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&out.stderr)
        );
    };
    run(&["init", "--quiet", "."]);
    std::fs::write(seed.join(".item-settings"), format!("{items}\n")).unwrap();
    run(&["add", ".item-settings"]);
    run(&["commit", "--quiet", "-m", "item settings"]);
    run(&[
        "push",
        "--quiet",
        &remote.to_string_lossy(),
        "HEAD:refs/heads/main",
    ]);
    let _ = std::fs::remove_dir_all(&seed);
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

/// The data copy `tarpi connect --use git` works in (`remote/git-<hash>`,
/// distinct from the bare cache repo that holds `repo.git`).
fn git_data_copy(cfg: &Path) -> Option<PathBuf> {
    let mut dirs: Vec<PathBuf> = std::fs::read_dir(cfg.join("remote"))
        .ok()?
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.is_dir()
                && p.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.starts_with("git-"))
                && !p.join("repo.git").exists()
        })
        .collect();
    dirs.sort();
    dirs.into_iter().next()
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
            "sync:\n  use: git\n  server:\n    serve_url: 127.0.0.1:1\n  git:\n    remote: {}\n    branch: main\n",
            remote_url(&remote)
        ),
    );
    let s = Sess::start(&xb, &["connect"], (100, 30));
    check(
        s.wait_for("Tarpi", "connect uses git picker"),
        "plain `tarpi connect` followed sync.use: git and pulled characters",
    );
    let copy_b = git_data_copy(&cb);
    check(
        copy_b
            .as_ref()
            .is_some_and(|r| r.join("characters/Tarpi.json").exists()),
        "connect --use git pulled the repository into its own data copy",
    );
    check(
        !cb.join("characters/Tarpi.json").exists(),
        "connect --use git leaves the device's local data untouched",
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
            "sync:\n  use: server\n  server:\n    serve_url: 127.0.0.1:1\n  git:\n    remote: {}\n    branch: main\n",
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
        git_data_copy(&cc).is_some_and(|r| r.join("characters/Tarpi.json").exists()),
        "--use git override pulled the repository into its data copy",
    );
    check(
        !cc.join("characters/Tarpi.json").exists(),
        "--use git override leaves local characters untouched",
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
    let s = Sess::start(&xb, &["connect", "--use", "git"], (100, 30));
    check(
        s.wait_for("Tarpi", "git live picker"),
        "connect --use git pulls and opens the character picker",
    );
    let copy_b = git_data_copy(&cb);
    check(
        copy_b
            .as_ref()
            .is_some_and(|r| r.join("characters/Tarpi.json").exists()),
        "connect copy holds the pulled character before the chat opens",
    );
    s.key("Enter");
    check(
        s.wait_for("She ladles broth", "git live startup pull"),
        "connected session opens the pulled chat from its copy",
    );
    type_line(&s, "hello git live");
    check(
        s.wait_for("Git live reply.", "git live reply"),
        "chat works while the git background session is active",
    );
    // The background session pushes the updated chat while it runs.
    check(
        wait_until(Duration::from_secs(15), || {
            git_show(&remote, "chats/Tarpi/Tarpi01.jsonl").contains("hello git live")
        }),
        "background git session pushes the updated chat while running",
    );
    // A change written into the connect copy is picked up by the background session.
    let copy_b = copy_b.expect("git data copy");
    std::fs::write(
        copy_b.join("characters/Background.json"),
        "{\"name\":\"Background\"}",
    )
    .unwrap();
    check(
        wait_until(Duration::from_secs(15), || {
            git_names(&remote).contains("characters/Background.json")
        }),
        "background git session pushes a copy change while the chat runs",
    );
    check(
        !cb.join("characters/Background.json").exists(),
        "connected-session edits stay in the Git copy, not local data",
    );
    type_line(&s, "/quit");
    check(
        s.wait_exit(Duration::from_secs(8)) == Some(0),
        "live git-synced chat quits cleanly",
    );
    s.stop();
    check(
        git_show(&remote, "chats/Tarpi/Tarpi01.jsonl").contains("hello git live"),
        "the pushed chat stays in the repository after quit (no final round needed)",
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
            "sync:\n  use: server\n  server:\n    serve_url: 127.0.0.1:{port}\n    serve_trust_all: true\n    encrypted: false\n  git:\n    remote: {}\n    branch: main\n",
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

/// Plain sessions never start Git sync, `tarpi -l` creates no cache, and
/// `connect --use git` works in its own copy, pulling the repository before
/// the picker opens each time.
pub fn sc_git_deferred_startup() {
    let remote = make_remote("gitdefer");
    let (xa, ca) = fixture::make_xdg("gitdefer-a", 4, None::<fn(&Path)>);
    write_config(
        &ca,
        &git_config("git", &remote, "chat, system", "    clean_api_keys: true\n"),
    );
    let (rc, _out, err) = run_cli(&["git-sync", "--once"], &xa);
    check(rc == 0, &format!("A pushes seed data ({err:?})"));
    std::fs::write(
        ca.join("characters/Background.json"),
        "{\"name\":\"Background\"}",
    )
    .unwrap();
    let (rc, _out, err) = run_cli(&["git-sync", "--once"], &xa);
    check(rc == 0, &format!("A pushes a new character ({err:?})"));

    // `tarpi -l` on a fresh device: lists without starting git sync at all.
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
        !cc.join("remote").exists(),
        "-l does not start git sync (no cache or copy created)",
    );

    // Plain `tarpi` with git configured never starts a sync session: it opens
    // the local fixture, creates no git copy/cache, and neither pulls nor pushes.
    let mock = MockServer::start("llamacpp", 10);
    let (xb, cb) = fixture::make_xdg("gitdefer-b", 4, None::<fn(&Path)>);
    fixture::write_api(&cb, "llamacpp", mock.port(), "", None, "");
    write_config(
        &cb,
        &git_config("git", &remote, "chat, system", "    clean_api_keys: true\n"),
    );
    std::fs::write(
        cb.join("characters/PlainOnly.json"),
        "{\"name\":\"PlainOnly\"}",
    )
    .unwrap();
    let s = Sess::start(&xb, &["Tarpi", "Tarpi01"], (100, 30));
    check(
        s.wait_for("She ladles broth", "plain local chat"),
        "plain tarpi session opens its local chat",
    );
    check(
        !cb.join("remote").exists(),
        "plain tarpi starts no git cache or connect copy",
    );
    type_line(&s, "/quit");
    check(
        s.wait_exit(Duration::from_secs(8)) == Some(0),
        "plain session quits cleanly",
    );
    s.stop();
    check(
        !cb.join("characters/Background.json").exists(),
        "plain session does not pull repository files into local data",
    );
    check(
        !git_names(&remote).contains("characters/PlainOnly.json"),
        "plain session does not push local files to the repository",
    );

    // `connect --use git` on the fresh device works in its own copy and pulls
    // the repository before opening the picker.
    let s = Sess::start(&xb, &["connect", "--use", "git"], (100, 30));
    check(
        s.wait_for("Tarpi", "fresh connect picker"),
        "fresh connect --use git opens the picker from the repository",
    );
    let copy_b = git_data_copy(&cb);
    check(
        copy_b
            .as_ref()
            .is_some_and(|r| r.join("characters/Background.json").exists()),
        "fresh connect copy pulled the repository character before opening",
    );
    check(
        copy_b
            .as_ref()
            .is_some_and(|r| r.join("chats/Tarpi/Tarpi01.jsonl").exists()),
        "fresh connect copy pulled the repository chat before opening",
    );
    // The copy also holds Background (sorted before Tarpi); move past it.
    s.send_settle("\x1b[B", Duration::from_millis(50));
    s.key("Enter");
    check(
        s.wait_for("She ladles broth", "connect pulled chat"),
        "picking Tarpi opens the repository chat in the connect copy",
    );
    type_line(&s, "/quit");
    check(
        s.wait_exit(Duration::from_secs(8)) == Some(0),
        "connect session quits cleanly",
    );
    s.stop();
    check(
        !cb.join("characters/Background.json").exists(),
        "connect copy stays separate from the device's local characters",
    );

    // A pushes another character; the next connect --use git pulls it before
    // the picker opens (strict initial round for connect sessions).
    std::fs::write(ca.join("characters/Later.json"), "{\"name\":\"Later\"}").unwrap();
    let (rc, _out, err) = run_cli(&["git-sync", "--once"], &xa);
    check(rc == 0, &format!("A pushes Later.json ({err:?})"));
    let s = Sess::start(&xb, &["connect", "--use", "git"], (100, 30));
    check(
        s.wait_for("Tarpi", "reconnect picker"),
        "later connect --use git opens the picker",
    );
    check(
        git_data_copy(&cb).is_some_and(|r| r.join("characters/Later.json").exists()),
        "later connect pulls the new repository file before opening",
    );
    s.key("Esc");
    check(
        s.wait_exit(Duration::from_secs(5)) == Some(0),
        "Esc exits the reconnect picker cleanly",
    );
    s.stop();
}

fn git_show_branch(remote: &Path, branch: &str, path: &str) -> String {
    git_out(remote, &["show", &format!("refs/heads/{branch}:{path}")])
}

fn git_branches(remote: &Path) -> String {
    git_out(
        remote,
        &["for-each-ref", "--format=%(refname:short)", "refs/heads"],
    )
}

pub fn sc_git_path_prefix_and_branch() {
    let remote = make_remote("gitprefix");
    let (xa, ca) = fixture::make_xdg("gitprefix-a", 4, None::<fn(&Path)>);
    write_config(
        &ca,
        &format!(
            "sync:\n  use: git\n  git:\n    remote: {}\n    branch: dev\n    path: tarpi/sub\n    clean_api_keys: true\n",
            remote_url(&remote)
        ),
    );
    let (rc, sout, serr) = run_cli(&["git-sync", "--set-items", "chat"], &xa);
    check(
        rc == 0 && sout.contains(".item-settings") && sout.contains("chat"),
        &format!(
            "git-sync --set-items saves the repository item settings ({})",
            output_text(rc, &sout, &serr)
        ),
    );
    check(
        git_out(
            &remote,
            &["show", "refs/heads/dev:tarpi/sub/.item-settings"],
        ) == "chat",
        ".item-settings is committed under the configured path prefix",
    );
    let (rc, out, err) = run_cli(&["git-sync", "--once"], &xa);
    check(
        rc == 0 && out.contains("uploaded"),
        &format!(
            "first push to dev under tarpi/sub succeeds ({})",
            output_text(rc, &out, &err)
        ),
    );
    check(
        git_branches(&remote) == "dev",
        &format!(
            "the configured branch dev is created and main is absent ({:?})",
            git_branches(&remote)
        ),
    );
    let dev_names = git_out(&remote, &["ls-tree", "-r", "--name-only", "refs/heads/dev"]);
    check(
        dev_names.contains("tarpi/sub/characters/Tarpi.json"),
        "characters are stored under the configured path prefix",
    );
    check(
        dev_names.contains("tarpi/sub/chats/Tarpi/Tarpi01.jsonl"),
        "chats are stored under the configured path prefix",
    );
    check(
        !dev_names.lines().any(|l| l.starts_with("characters/")),
        "no file is written at the repository root",
    );
    check(
        !dev_names.contains("api.yaml"),
        "items [chat] excludes api.yaml even under a prefix",
    );
    // --status reports the configured provider scope.
    let (rc, sout, serr) = run_cli(&["git-sync", "--status"], &xa);
    check(
        rc == 0
            && sout.contains("branch: dev")
            && sout.contains("path: tarpi/sub")
            && sout.contains("items: chat")
            && sout.contains("api keys: cleaned"),
        &format!(
            "--status reports branch, path, items and key cleaning ({})",
            output_text(rc, &sout, &serr)
        ),
    );
    check(
        sout.contains("last commit:") && !sout.contains("last commit: none"),
        "--status reports the last pushed commit",
    );
    // A second device with the same path/branch pulls into its own data.
    let (xb, cb) = fixture::make_xdg("gitprefix-b", 4, None::<fn(&Path)>);
    remove_chat_data(&cb);
    write_config(
        &cb,
        &format!(
            "sync:\n  use: git\n  git:\n    remote: {}\n    branch: dev\n    path: tarpi/sub\n    clean_api_keys: true\n",
            remote_url(&remote)
        ),
    );
    let (rc, out, err) = run_cli(&["git-sync", "--pull"], &xb);
    check(
        rc == 0 && out.contains("downloaded"),
        &format!(
            "second device pulls the prefixed branch ({})",
            output_text(rc, &out, &err)
        ),
    );
    check(
        cb.join("characters/Tarpi.json").exists() && cb.join("chats/Tarpi/Tarpi01.jsonl").exists(),
        "pulled files land in the device's own root, not under a prefix",
    );
    // Changing path re-uploads from the new prefix and keeps the old files.
    std::fs::write(ca.join("characters/Extra.json"), "{\"name\":\"Extra\"}").unwrap();
    write_config(
        &ca,
        &format!(
            "sync:\n  use: git\n  git:\n    remote: {}\n    branch: dev\n    path: tarpi/other\n    clean_api_keys: true\n",
            remote_url(&remote)
        ),
    );
    let (rc, _sout, serr) = run_cli(&["git-sync", "--set-items", "chat"], &xa);
    check(
        rc == 0,
        &format!("--set-items works after a path change ({serr})"),
    );
    let (rc, out, err) = run_cli(&["git-sync", "--once"], &xa);
    check(
        rc == 0,
        &format!(
            "switching path pushes successfully ({})",
            output_text(rc, &out, &err)
        ),
    );
    let both = git_out(&remote, &["ls-tree", "-r", "--name-only", "refs/heads/dev"]);
    check(
        both.contains("tarpi/other/characters/Extra.json"),
        "the new path prefix stores the new file",
    );
    check(
        both.contains("tarpi/sub/characters/Tarpi.json"),
        "files under the old path prefix are not deleted",
    );
    check(
        !both.lines().any(|l| l.starts_with("characters/")),
        "the path change still writes nothing at the repository root",
    );
    // The old path can still be read directly from the branch.
    check(
        git_show_branch(&remote, "dev", "tarpi/sub/chats/Tarpi/Tarpi01.jsonl")
            .contains("She ladles broth")
            || git_show_branch(&remote, "dev", "tarpi/sub/chats/Tarpi/Tarpi01.jsonl")
                .contains("Tarpi"),
        "old prefixed chat content is intact on the branch",
    );
}

fn run_tarpi_env(args: &[&str], xdg: &Path, env: &[(&str, Option<&str>)]) -> (i32, String, String) {
    let mut cmd = Command::new(fixture::binary());
    cmd.args(args)
        .current_dir(fixture::root())
        .env("XDG_CONFIG_HOME", xdg);
    for (k, v) in env {
        match v {
            Some(v) => {
                cmd.env(k, v);
            }
            None => {
                cmd.env_remove(k);
            }
        }
    }
    let out = cmd.output().expect("run tarpi");
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

pub fn sc_git_auth_and_validation_errors() {
    let (xdg, cfg) = fixture::make_xdg("giterrors", 4, None::<fn(&Path)>);
    let (rc, out, _err) = run_cli(&["git-sync", "--status"], &xdg);
    check(
        rc == 0 && out.contains("configured: no"),
        &format!("status without a configured remote explains what is missing: {out}"),
    );
    let check_err = |label: &str,
                     yaml: &str,
                     expected: &[&str],
                     args: &[&str],
                     env: &[(&str, Option<&str>)]| {
        write_config(&cfg, yaml);
        let (rc, out, err) = if env.is_empty() {
            run_cli(args, &xdg)
        } else {
            run_tarpi_env(args, &xdg, env)
        };
        let text = format!("{out}\n{err}");
        check(
            rc != 0 && expected.iter().all(|e| text.contains(e)),
            &format!(
                "{label}: expected {:?} in failure ({})",
                expected,
                output_text(rc, &out, &err)
            ),
        );
    };
    check_err(
        "unknown auth mode",
        "sync:\n  git:\n    remote: https://example.com/r.git\n    auth: bogus\n",
        &["sync.git.auth: expected auto, ssh, token or helper, got `bogus`"],
        &["git-sync", "--status"],
        &[],
    );
    check_err(
        "token auth on an SSH remote",
        "sync:\n  git:\n    remote: git@example.com:me/data.git\n    auth: token\n",
        &["`token` requires an http(s) remote URL", "SSH"],
        &["git-sync", "--status"],
        &[],
    );
    check_err(
        "helper auth on a file remote",
        "sync:\n  git:\n    remote: file:///tmp/repo.git\n    auth: helper\n",
        &["`helper` requires an http(s) remote URL", "file://"],
        &["git-sync", "--status"],
        &[],
    );
    check_err(
        "ssh auth on an HTTPS remote",
        "sync:\n  git:\n    remote: https://example.com/r.git\n    auth: ssh\n",
        &["`ssh` requires an SSH remote", "HTTP(S)"],
        &["git-sync", "--status"],
        &[],
    );
    check_err(
        "invalid branch name",
        "sync:\n  git:\n    remote: https://example.com/r.git\n    branch: \"bad branch\"\n",
        &["sync.git.branch: invalid branch name `bad branch`"],
        &["git-sync", "--status"],
        &[],
    );
    check_err(
        "invalid branch with double dots",
        "sync:\n  git:\n    remote: https://example.com/r.git\n    branch: bad..name\n",
        &["sync.git.branch: invalid branch name `bad..name`"],
        &["git-sync", "--status"],
        &[],
    );
    check_err(
        "double-slash repository path",
        "sync:\n  git:\n    remote: https://example.com/r.git\n    path: a//b\n",
        &["sync.git.path: invalid repository path `a//b`"],
        &["git-sync", "--status"],
        &[],
    );
    check_err(
        "traversal path",
        "sync:\n  git:\n    remote: https://example.com/r.git\n    path: \"a/../b\"\n",
        &["sync.git.path: invalid repository path `a/../b`"],
        &["git-sync", "--status"],
        &[],
    );
    check_err(
        "embedded remote credentials",
        "sync:\n  git:\n    remote: https://user:secret@example.com/r.git\n",
        &["sync.git.remote must not embed credentials in an http(s) URL"],
        &["git-sync", "--status"],
        &[],
    );
    check_err(
        "invalid token_env name",
        "sync:\n  git:\n    remote: https://example.com/r.git\n    auth: token\n    token_env: \"BAD NAME\"\n",
        &["sync.git.token_env: invalid environment variable name"],
        &["git-sync", "--status"],
        &[],
    );
    check(
        !cfg.join("remote/git/repo.git").exists(),
        "invalid configurations fail before creating a Git cache repository",
    );
    // A valid token configuration still fails clearly when the env var is missing.
    check_err(
        "missing token environment variable",
        "sync:\n  git:\n    remote: https://example.com/r.git\n    auth: token\n    token_env: TARPI_GIT_MISSING_HARNESS_TOKEN\n",
        &[
            "sync.git.auth: token needs environment variable TARPI_GIT_MISSING_HARNESS_TOKEN to be set",
        ],
        &["git-sync", "--once"],
        &[("TARPI_GIT_MISSING_HARNESS_TOKEN", None)],
    );
}

pub fn sc_git_conflict_delete_rules() {
    let remote = make_remote("gitdelconf");
    let (xa, ca) = fixture::make_xdg("gitdelconf-a", 4, None::<fn(&Path)>);
    write_config(
        &ca,
        &git_config("git", &remote, "chat, system", "    clean_api_keys: true\n"),
    );
    let (rc, _out, err) = run_cli(&["git-sync", "--once"], &xa);
    check(rc == 0, &format!("A pushes seed data ({err:?})"));
    let (xb, cb) = fixture::make_xdg("gitdelconf-b", 4, None::<fn(&Path)>);
    remove_chat_data(&cb);
    write_config(
        &cb,
        &git_config("git", &remote, "chat, system", "    clean_api_keys: true\n"),
    );
    let (rc, _out, err) = run_cli(&["git-sync", "--once"], &xb);
    check(rc == 0, &format!("B pulls seed data ({err:?})"));
    check(
        cb.join("characters/Tarpi.json").exists() && cb.join("persona/user.yaml").exists(),
        "both devices start with the character and persona files",
    );
    // 1. Remote modification beats a local deletion (file is restored).
    let card_path_a = ca.join("characters/Tarpi.json");
    let card_path_b = cb.join("characters/Tarpi.json");
    let mut card: Value =
        serde_json::from_str(&std::fs::read_to_string(&card_path_a).unwrap_or_default())
            .unwrap_or(Value::Null);
    card["description"] = serde_json::json!("REMOTE-MODIFIED-CARD");
    std::fs::write(&card_path_a, serde_json::to_string_pretty(&card).unwrap()).unwrap();
    let (rc, out, err) = run_cli(&["git-sync", "--push"], &xa);
    check(
        rc == 0 && out.contains("uploaded"),
        &format!(
            "A pushes the modified card ({})",
            output_text(rc, &out, &err)
        ),
    );
    std::fs::remove_file(&card_path_b).unwrap();
    let (rc, out, err) = run_cli(&["git-sync", "--once"], &xb);
    check(
        rc == 0,
        &format!(
            "B modifies-vs-delete round succeeds ({})",
            output_text(rc, &out, &err)
        ),
    );
    check(
        std::fs::read_to_string(&card_path_b)
            .unwrap_or_default()
            .contains("REMOTE-MODIFIED-CARD"),
        "the remote modification pulls back over B's deletion",
    );
    check(
        git_show(&remote, "characters/Tarpi.json").contains("REMOTE-MODIFIED-CARD"),
        "the remote keeps the modified card",
    );
    // 2. Local modification beats a remote deletion (it is pushed back).
    let persona_path_a = ca.join("persona/user.yaml");
    let persona_path_b = cb.join("persona/user.yaml");
    std::fs::remove_file(&persona_path_a).unwrap();
    let (rc, out, err) = run_cli(&["git-sync", "--push"], &xa);
    check(
        rc == 0 && out.contains("deleted"),
        &format!(
            "A deletes persona/user.yaml in the repository ({})",
            output_text(rc, &out, &err)
        ),
    );
    check(
        !git_names(&remote).contains("persona/user.yaml"),
        "the remote deletion is visible before B syncs",
    );
    std::fs::write(
        &persona_path_b,
        "name: User\ntitle: Modified Locally\ndescription: LOCAL-MODIFIED-PERSONA\nposition: 0\ndepth: 2\nrole: 0\nlorebook: \"\"\n",
    )
    .unwrap();
    let (rc, out, err) = run_cli(&["git-sync", "--once"], &xb);
    check(
        rc == 0,
        &format!(
            "B delete-vs-modify round succeeds ({})",
            output_text(rc, &out, &err)
        ),
    );
    check(
        std::fs::read_to_string(&persona_path_b)
            .unwrap_or_default()
            .contains("LOCAL-MODIFIED-PERSONA"),
        "B's local modification survives the remote deletion",
    );
    check(
        git_names(&remote).contains("persona/user.yaml")
            && git_show(&remote, "persona/user.yaml").contains("LOCAL-MODIFIED-PERSONA"),
        "the modified file is pushed back to the repository",
    );
    // 3. An unchanged deletion is propagated normally.
    let chat_a = ca.join("chats/Tarpi/Tarpi01.jsonl");
    let chat_b = cb.join("chats/Tarpi/Tarpi01.jsonl");
    check(
        chat_a.exists() && chat_b.exists(),
        "both devices have the chat before deleting",
    );
    std::fs::remove_file(&chat_a).unwrap();
    let (rc, out, err) = run_cli(&["git-sync", "--push"], &xa);
    check(
        rc == 0 && out.contains("deleted"),
        &format!(
            "A pushes the chat deletion ({})",
            output_text(rc, &out, &err)
        ),
    );
    check(
        !git_names(&remote).contains("chats/Tarpi/Tarpi01.jsonl"),
        "the chat is gone from the repository",
    );
    let (rc, out, err) = run_cli(&["git-sync", "--once"], &xb);
    check(
        rc == 0 && out.contains("deleted"),
        &format!(
            "B applies the unchanged remote deletion ({})",
            output_text(rc, &out, &err)
        ),
    );
    check(!chat_b.exists(), "the unchanged local chat is removed on B");
    // A modification wins in the other direction too: B modifies while A deletes.
    let b_persona = cb.join("persona/user.yaml");
    let a_persona = ca.join("persona/user.yaml");
    // Restore persona on A by pulling B's pushed modification first.
    let (rc, _out, err) = run_cli(&["git-sync", "--pull"], &xa);
    check(
        rc == 0 && a_persona.exists(),
        &format!("A pulls the restored persona ({err:?})"),
    );
    std::fs::remove_file(&a_persona).unwrap();
    let (rc, out, err) = run_cli(&["git-sync", "--push"], &xa);
    check(
        rc == 0 && out.contains("deleted"),
        &format!("A deletes persona again ({})", output_text(rc, &out, &err)),
    );
    std::fs::write(
        &b_persona,
        "name: User\ntitle: Still Local\ndescription: STILL-LOCAL\nposition: 0\ndepth: 2\nrole: 0\nlorebook: \"\"\n",
    )
    .unwrap();
    let (rc, _out, err) = run_cli(&["git-sync", "--once"], &xb);
    check(
        rc == 0,
        &format!("B keeps its newer persona edit ({err:?})"),
    );
    check(
        std::fs::read_to_string(&b_persona)
            .unwrap_or_default()
            .contains("STILL-LOCAL")
            && git_show(&remote, "persona/user.yaml").contains("STILL-LOCAL"),
        "the newer local modification beats the deletion and is uploaded",
    );
}

pub fn sc_git_connect_seeds_empty_repo() {
    let remote = make_remote("gitseed");
    let mock = MockServer::start("llamacpp", 10);
    mock.set_scripted(vec!["Seeded git reply.".into()]);
    let (xa, ca) = fixture::make_xdg("gitseed-a", 4, None::<fn(&Path)>);
    fixture::write_api(&ca, "llamacpp", mock.port(), "", None, "");
    write_config(
        &ca,
        &format!(
            "sync:\n  use: git\n  git:\n    remote: {}\n    branch: main\n    interval_secs: 1\n    clean_api_keys: true\n",
            remote_url(&remote)
        ),
    );
    check(
        git_branches(&remote).is_empty(),
        "the repository starts with no branches or files",
    );
    let s = Sess::start(&xa, &["connect", "--use", "git"], (100, 30));
    check(
        s.wait_for("Tarpi", "empty repo connect picker"),
        "connect --use git on an empty repository opens the picker",
    );
    let copy = git_data_copy(&ca);
    check(
        copy.as_ref()
            .is_some_and(|r| r.join("characters/Tarpi.json").exists()),
        "the fresh connect copy is seeded from local characters",
    );
    check(
        copy.as_ref()
            .is_some_and(|r| r.join("chats/Tarpi/Tarpi01.jsonl").exists()),
        "the fresh connect copy is seeded from the local chat",
    );
    check(
        wait_until(Duration::from_secs(15), || {
            git_names(&remote).contains("characters/Tarpi.json")
                && git_names(&remote).contains("chats/Tarpi/Tarpi01.jsonl")
        }),
        "the seeded copy is pushed to the previously empty repository",
    );
    let copy = copy.expect("connect copy");
    check(
        copy.join("characters/Tarpi.json").exists() && ca.join("characters/Tarpi.json").exists(),
        "both the connect copy and the local data hold the character",
    );
    check(
        !git_names(&remote).contains("api.yaml"),
        "items [chat, system] does not upload api.yaml",
    );
    check(
        !copy.join("api.yaml").exists(),
        "the seeded connect copy does not include api.yaml",
    );
    s.key("Enter");
    check(
        s.wait_for("She ladles broth", "seeded connect chat"),
        "choosing Tarpi opens the seeded chat in the connect copy",
    );
    type_line(&s, "hello empty seed");
    check(
        s.wait_for("Seeded git reply.", "seed reply"),
        "the seeded connect session chats through the local API connection",
    );
    check(
        wait_until(Duration::from_secs(15), || {
            git_show(&remote, "chats/Tarpi/Tarpi01.jsonl").contains("hello empty seed")
        }),
        "new messages from the seeded session sync to the repository",
    );
    check(
        wait_until(Duration::from_secs(15), || {
            git_show(&remote, "chats/Tarpi/Tarpi01.jsonl").contains("Seeded git reply.")
        }),
        "the assistant reply also reaches the repository",
    );
    check(
        std::fs::read_to_string(ca.join("chats/Tarpi/Tarpi01.jsonl"))
            .unwrap_or_default()
            .contains("She ladles broth")
            && !std::fs::read_to_string(ca.join("chats/Tarpi/Tarpi01.jsonl"))
                .unwrap_or_default()
                .contains("hello empty seed"),
        "the connected session writes only to its copy, never the local chat",
    );
    type_line(&s, "/quit");
    check(
        s.wait_exit(Duration::from_secs(8)) == Some(0),
        "the seeded connect session quits cleanly",
    );
    s.stop();
    check(
        ca.join("remote").is_dir() && git_data_copy(&ca).is_some(),
        "the git cache and separate data copy live under the remote directory",
    );
    check(
        git_show(&remote, "characters/Tarpi.json").contains("Tarpi"),
        "the repository ends with the seeded character card",
    );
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
        ("git_path_prefix_branch", sc_git_path_prefix_and_branch),
        (
            "git_auth_validation_errors",
            sc_git_auth_and_validation_errors,
        ),
        ("git_conflict_delete_rules", sc_git_conflict_delete_rules),
        (
            "git_connect_empty_repo_seed",
            sc_git_connect_seeds_empty_repo,
        ),
    ]
}
