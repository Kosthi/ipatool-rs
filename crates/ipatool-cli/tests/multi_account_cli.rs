use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};

use ipatool_core::account_store::AccountStore;
use ipatool_core::credential::StoreMode;
use ipatool_core::model::{Account, AccountId, ProfileAlias};

struct CliSandbox {
    dir: PathBuf,
}

impl CliSandbox {
    fn new(tag: &str) -> Self {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "ipatool-cli-integ-{tag}-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create sandbox dir");
        Self { dir }
    }

    fn data_dir(&self) -> &Path {
        &self.dir
    }

    fn cmd(&self) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_ipatool"));
        cmd.env("IPATOOL_DATA_DIR", &self.dir)
            .env("IPATOOL_CREDENTIAL_STORE", "file")
            .env_remove("IPATOOL_ACCOUNT");
        cmd
    }

    fn run(&self, args: &[&str]) -> Output {
        self.cmd()
            .args(args)
            .stdin(Stdio::null())
            .output()
            .expect("run ipatool binary")
    }

    fn run_with_env(&self, args: &[&str], envs: &[(&str, &str)]) -> Output {
        let mut cmd = self.cmd();
        cmd.args(args).stdin(Stdio::null());
        for (k, v) in envs {
            cmd.env(k, v);
        }
        cmd.output().expect("run ipatool binary with env")
    }

    fn run_with_stdin(&self, args: &[&str], stdin_data: &str) -> Output {
        let mut child = self
            .cmd()
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn ipatool binary");
        child
            .stdin
            .take()
            .unwrap()
            .write_all(stdin_data.as_bytes())
            .expect("write stdin");
        child.wait_with_output().expect("wait ipatool binary")
    }

    fn seed_account(
        &self,
        dsid: &str,
        email: &str,
        name: &str,
        store_front: &str,
        alias: Option<&str>,
        set_active: bool,
    ) {
        let store =
            AccountStore::open_in_with_mode(&self.dir, StoreMode::File).expect("open AccountStore");
        let acc = Account {
            email: email.to_string(),
            password_token: format!("SECRET_TOKEN_FOR_{dsid}"),
            directory_services_id: dsid.to_string(),
            name: name.to_string(),
            store_front: store_front.to_string(),
            pod: Some("25".to_string()),
            password: Some(format!("SECRET_PASSWORD_FOR_{dsid}")),
        };
        let parsed_alias = alias.map(|a| ProfileAlias::new(a).expect("valid test alias"));
        let outcome = store
            .upsert_login(&acc, parsed_alias, set_active)
            .expect("seed account");
        let cookie_path = store.cookie_path_for(&outcome.metadata.id);
        let jar = ipatool_core::client::cookie_jar::new_cookie_store(None).expect("new cookie jar");
        ipatool_core::client::cookie_jar::save_cookie_store(&jar, &cookie_path)
            .expect("seed cookies");
    }
}

impl Drop for CliSandbox {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn stdout_str(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn stderr_str(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

#[test]
fn v040_legacy_single_account_credentials_and_cookies_migrate_lazily_and_never_leak_secrets() {
    let sb = CliSandbox::new("v040-migration");

    // Seed v0.4.0 layout: `<data_dir>/credentials.json` + `<data_dir>/cookies.json` (no `accounts.json`).
    let legacy_creds = serde_json::json!({
        "email": "legacy@example.com",
        "password_token": "ULTRA_SECRET_TOKEN_V040",
        "directory_services_id": "192837465",
        "name": "Legacy User",
        "store_front": "143441-1,29",
        "pod": "42",
        "password": "ULTRA_SECRET_PASSWORD_V040"
    });
    let legacy_cred_path = sb.data_dir().join("credentials.json");
    let legacy_cookie_path = sb.data_dir().join("cookies.json");
    std::fs::write(
        &legacy_cred_path,
        serde_json::to_vec_pretty(&legacy_creds).unwrap(),
    )
    .unwrap();
    std::fs::write(&legacy_cookie_path, b"[{\"name\":\"mz_at0\"}]").unwrap();

    // Run `ipatool auth info --format json` -> triggers lazy migration.
    let info_out = sb.run(&["auth", "info", "--format", "json"]);
    assert!(
        info_out.status.success(),
        "auth info failed: {}",
        stderr_str(&info_out)
    );

    let out_json_raw = stdout_str(&info_out);
    assert!(
        !out_json_raw.contains("ULTRA_SECRET_TOKEN_V040"),
        "JSON output leaked password_token: {out_json_raw}"
    );
    assert!(
        !out_json_raw.contains("ULTRA_SECRET_PASSWORD_V040"),
        "JSON output leaked password: {out_json_raw}"
    );

    let parsed: serde_json::Value = serde_json::from_str(&out_json_raw).unwrap();
    assert!(parsed.get("password").is_none());
    assert!(parsed.get("password_token").is_none());
    assert_eq!(parsed["id"], "192837465");
    assert_eq!(parsed["email"], "legacy@example.com");
    assert_eq!(parsed["directory_services_id"], "192837465");
    assert_eq!(parsed["name"], "Legacy User");
    assert_eq!(parsed["store_front"], "143441-1,29");
    assert_eq!(parsed["country_code"], "US");
    assert_eq!(parsed["pod"], "42");
    assert_eq!(parsed["active"], true);
    assert_eq!(parsed["credential_store"], "file");

    // Verify filesystem state after migration.
    assert!(sb.data_dir().join("accounts.json").is_file());
    assert!(
        !legacy_cred_path.exists(),
        "legacy credentials.json must be removed"
    );
    assert!(
        !legacy_cookie_path.exists(),
        "legacy cookies.json must be removed"
    );

    let new_cred = sb
        .data_dir()
        .join("accounts")
        .join("192837465")
        .join("credentials.json");
    let new_cookie = sb
        .data_dir()
        .join("accounts")
        .join("192837465")
        .join("cookies.json");
    assert!(new_cred.is_file());
    assert_eq!(
        std::fs::read(&new_cookie).unwrap(),
        b"[{\"name\":\"mz_at0\"}]"
    );

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        for path in [sb.data_dir().join("accounts.json"), new_cred, new_cookie] {
            let mode = std::fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600, "expected 0600 on {}", path.display());
        }
        for dir_path in [
            sb.data_dir().join("accounts"),
            sb.data_dir().join("accounts").join("192837465"),
        ] {
            let mode = std::fs::metadata(&dir_path).unwrap().permissions().mode();
            assert_eq!(
                mode & 0o777,
                0o700,
                "expected 0700 on {}",
                dir_path.display()
            );
        }
    }

    // Text mode `auth info` must also never leak secrets.
    let info_text = sb.run(&["auth", "info"]);
    assert!(info_text.status.success());
    let text = stdout_str(&info_text);
    assert!(!text.contains("ULTRA_SECRET_TOKEN_V040"));
    assert!(!text.contains("ULTRA_SECRET_PASSWORD_V040"));
    assert!(text.contains("legacy@example.com"));
}

#[test]
fn auth_list_text_and_json_formats_and_ls_alias() {
    let sb = CliSandbox::new("list");
    sb.seed_account(
        "1001",
        "alice@example.com",
        "Alice US",
        "143441-1,29",
        Some("us"),
        true,
    );
    sb.seed_account(
        "2002",
        "bob@example.jp",
        "Bob JP",
        "143462-9,29",
        None,
        false,
    );

    // `auth ls` (text)
    let text_out = sb.run(&["auth", "ls"]);
    assert!(text_out.status.success());
    let text = stdout_str(&text_out);
    assert!(text.contains("ALIAS"));
    assert!(text.contains("* us"));
    assert!(text.contains("alice@example.com"));
    assert!(text.contains("US"));
    assert!(text.contains("bob@example.jp"));
    assert!(text.contains("JP"));
    assert!(!text.contains("SECRET_TOKEN_FOR_"));
    assert!(!text.contains("SECRET_PASSWORD_FOR_"));

    // `auth list --format json` with `IPATOOL_ACCOUNT` env override set
    let json_out = sb.run_with_env(
        &["auth", "list", "--format", "json"],
        &[("IPATOOL_ACCOUNT", "2002")],
    );
    assert!(json_out.status.success());
    let raw = stdout_str(&json_out);
    assert!(!raw.contains("SECRET_TOKEN_FOR_"));
    assert!(!raw.contains("SECRET_PASSWORD_FOR_"));

    let payload: serde_json::Value = serde_json::from_str(&raw).unwrap();
    assert_eq!(payload["active_account_id"], "1001");
    assert_eq!(payload["env_override"], "2002");
    let accounts = payload["accounts"].as_array().unwrap();
    assert_eq!(accounts.len(), 2);
    assert_eq!(accounts[0]["id"], "1001");
    assert_eq!(accounts[0]["active"], true);
    assert_eq!(accounts[1]["id"], "2002");
    assert_eq!(accounts[1]["active"], false);
}

#[test]
fn auth_switch_selectors_two_account_toggle_env_warning_and_three_account_selection() {
    let sb = CliSandbox::new("switch");
    sb.seed_account(
        "1001",
        "Alice@Example.com",
        "Alice",
        "143441-1,29",
        Some("work"),
        true,
    );
    sb.seed_account("2002", "Bob@Example.jp", "Bob", "143462-9,29", None, false);

    // 1. Two-account argument-less toggle: 1001 -> 2002 -> 1001
    let toggle1 = sb.run(&["auth", "switch", "--format", "json"]);
    assert!(toggle1.status.success());
    let v1: serde_json::Value = serde_json::from_str(&stdout_str(&toggle1)).unwrap();
    assert_eq!(v1["id"], "2002");
    assert_eq!(v1["active"], true);

    let toggle2 = sb.run(&["auth", "use", "--format", "json"]);
    assert!(toggle2.status.success());
    let v2: serde_json::Value = serde_json::from_str(&stdout_str(&toggle2)).unwrap();
    assert_eq!(v2["id"], "1001");

    // 2. Switch by unique country code (`jp`), email, DSID, and alias
    let by_cc = sb.run(&["auth", "switch", "jp", "--format", "json"]);
    assert!(by_cc.status.success());
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&stdout_str(&by_cc)).unwrap()["id"],
        "2002"
    );

    let by_email = sb.run(&["auth", "switch", "alice@example.com", "--format", "json"]);
    assert!(by_email.status.success());
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&stdout_str(&by_email)).unwrap()["id"],
        "1001"
    );

    let by_dsid = sb.run(&["auth", "switch", "2002", "--format", "json"]);
    assert!(by_dsid.status.success());
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&stdout_str(&by_dsid)).unwrap()["id"],
        "2002"
    );

    let by_alias = sb.run(&["auth", "switch", "WORK", "--format", "json"]);
    assert!(by_alias.status.success());
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&stdout_str(&by_alias)).unwrap()["id"],
        "1001"
    );

    // 3. When `IPATOOL_ACCOUNT` is set in env, `auth switch` emits a warning on stderr AND switches.
    let env_warn = sb.run_with_env(&["auth", "switch", "2002"], &[("IPATOOL_ACCOUNT", "work")]);
    assert!(env_warn.status.success());
    assert!(
        stderr_str(&env_warn).contains("IPATOOL_ACCOUNT=work"),
        "expected stderr warning about IPATOOL_ACCOUNT, got: {}",
        stderr_str(&env_warn)
    );

    // 4. Add a third account (second US account) -> country code `US` becomes ambiguous,
    //    and argument-less `auth switch --non-interactive` errors with candidates,
    //    while piped interactive selection `"3\n"` switches cleanly.
    sb.seed_account(
        "3003",
        "Carol@Example.com",
        "Carol",
        "143441-1,29",
        None,
        false,
    );

    let ambig = sb.run(&["auth", "switch", "US"]);
    assert!(!ambig.status.success());
    let ambig_err = stderr_str(&ambig);
    assert!(ambig_err.contains("Alice@Example.com"));
    assert!(ambig_err.contains("Carol@Example.com"));

    let non_inter = sb.run(&["auth", "switch", "--non-interactive"]);
    assert!(!non_inter.status.success());
    let non_inter_err = stderr_str(&non_inter);
    assert!(non_inter_err.contains("Alice@Example.com"));
    assert!(non_inter_err.contains("Bob@Example.jp"));
    assert!(non_inter_err.contains("Carol@Example.com"));

    let interactive = sb.run_with_stdin(&["auth", "switch", "--format", "json"], "3\n");
    assert!(
        interactive.status.success(),
        "interactive switch failed: {}",
        stderr_str(&interactive)
    );
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&stdout_str(&interactive)).unwrap()["id"],
        "3003"
    );
}

#[test]
fn auth_alias_set_update_unset_and_conflict_errors() {
    let sb = CliSandbox::new("alias");
    sb.seed_account("1001", "alice@example.com", "Alice", "143441", None, true);
    sb.seed_account("2002", "bob@example.jp", "Bob", "143462", Some("jp"), false);

    // Set alias
    let set_out = sb.run(&[
        "auth",
        "alias",
        "alice@example.com",
        "US-Main",
        "--format",
        "json",
    ]);
    assert!(set_out.status.success());
    let v: serde_json::Value = serde_json::from_str(&stdout_str(&set_out)).unwrap();
    assert_eq!(v["alias"], "us-main");

    // Rename alias using the old alias as selector
    let mod_out = sb.run(&["auth", "alias", "us-main", "primary", "--format", "json"]);
    assert!(mod_out.status.success());
    let v2: serde_json::Value = serde_json::from_str(&stdout_str(&mod_out)).unwrap();
    assert_eq!(v2["alias"], "primary");

    // Conflict with Bob's `"jp"` alias
    let conflict = sb.run(&["auth", "alias", "primary", "JP"]);
    assert!(!conflict.status.success());
    assert!(stderr_str(&conflict).contains("already in use"));

    // Invalid aliases (`all`, `default`, pure digits, `@`)
    for bad in ["all", "default", "999", "bad@alias"] {
        let bad_out = sb.run(&["auth", "alias", "primary", bad]);
        assert!(!bad_out.status.success(), "alias '{bad}' should fail");
    }

    // Mutual exclusion: both `<ALIAS>` and `--unset`, or neither
    let both = sb.run(&["auth", "alias", "primary", "newname", "--unset"]);
    assert!(!both.status.success());
    let neither = sb.run(&["auth", "alias", "primary"]);
    assert!(!neither.status.success());

    // `--unset` clears the alias
    let unset_out = sb.run(&["auth", "alias", "primary", "--unset", "--format", "json"]);
    assert!(unset_out.status.success());
    let v3: serde_json::Value = serde_json::from_str(&stdout_str(&unset_out)).unwrap();
    assert!(v3["alias"].is_null());
}

#[test]
fn auth_revoke_single_fallback_cookies_cleanup_and_revoke_all() {
    let sb = CliSandbox::new("revoke");
    sb.seed_account(
        "1001",
        "a@example.com",
        "Account A",
        "143441",
        Some("a"),
        true,
    );
    sb.seed_account(
        "2002",
        "b@example.jp",
        "Account B",
        "143462",
        Some("b"),
        true,
    );
    // Touch `1001` so `1001` is more recently used than `2002`, then add `3003` as active!
    assert!(sb.run(&["auth", "switch", "a"]).status.success());
    sb.seed_account(
        "3003",
        "c@example.co.uk",
        "Account C",
        "143444",
        Some("c"),
        true,
    );

    let id3 = AccountId::new("3003").unwrap();
    let cred3 = sb
        .data_dir()
        .join("accounts")
        .join(id3.as_str())
        .join("credentials.json");
    let cookie3 = sb
        .data_dir()
        .join("accounts")
        .join(id3.as_str())
        .join("cookies.json");
    assert!(cred3.is_file());
    assert!(cookie3.is_file());

    // Revoke active account (`3003`) -> falls back to `1001`, cleans `3003` credentials & cookies,
    // and announces fallback on stderr.
    let rev = sb.run(&["auth", "revoke"]);
    assert!(rev.status.success());
    let err = stderr_str(&rev);
    assert!(
        err.contains("a@example.com"),
        "expected stderr fallback announcement to a@example.com, got: {err}"
    );
    assert!(!cred3.exists());
    assert!(!cookie3.exists());
    assert!(!sb.data_dir().join("accounts").join("3003").exists());

    // Confirm active account is now `1001`
    let info = sb.run(&["auth", "info", "--format", "json"]);
    assert!(info.status.success());
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&stdout_str(&info)).unwrap()["id"],
        "1001"
    );

    // `auth logout --all` clears all remaining accounts and cookies
    let rev_all = sb.run(&["auth", "logout", "--all", "--format", "json"]);
    assert!(rev_all.status.success());
    let all_json: serde_json::Value = serde_json::from_str(&stdout_str(&rev_all)).unwrap();
    assert_eq!(all_json["revoked_all"], true);
    assert_eq!(all_json["count"], 2);

    assert!(
        !sb.data_dir()
            .join("accounts")
            .join("1001")
            .join("cookies.json")
            .exists()
    );
    assert!(
        !sb.data_dir()
            .join("accounts")
            .join("2002")
            .join("cookies.json")
            .exists()
    );

    let list_after = sb.run(&["auth", "list", "--format", "json"]);
    assert!(list_after.status.success());
    let list_json: serde_json::Value = serde_json::from_str(&stdout_str(&list_after)).unwrap();
    assert!(list_json["active_account_id"].is_null());
    assert_eq!(list_json["accounts"].as_array().unwrap().len(), 0);

    // `auth info` after `revoke --all` fails cleanly as signed out
    assert!(!sb.run(&["auth", "info"]).status.success());
}

#[test]
fn four_level_account_resolution_precedence() {
    let sb = CliSandbox::new("precedence");
    // Level 4: `active_account_id` -> 1001
    sb.seed_account(
        "1001",
        "active@example.com",
        "Active",
        "143441",
        Some("act"),
        true,
    );
    // Level 3: `IPATOOL_ACCOUNT` -> 2002
    sb.seed_account(
        "2002",
        "env@example.jp",
        "Env",
        "143462",
        Some("env-acc"),
        false,
    );
    // Level 2: `--account` -> 3003
    sb.seed_account(
        "3003",
        "flag@example.co.uk",
        "Flag",
        "143444",
        Some("flag-acc"),
        false,
    );
    // Level 1: positional `<ACCOUNT>` -> 4004
    sb.seed_account(
        "4004",
        "pos@example.de",
        "Positional",
        "143443",
        Some("pos-acc"),
        false,
    );

    // 1. Default (`active_account_id` = 1001)
    let out4 = sb.run(&["auth", "info", "--format", "json"]);
    assert!(out4.status.success());
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&stdout_str(&out4)).unwrap()["id"],
        "1001"
    );

    // 2. `IPATOOL_ACCOUNT` overrides `active_account_id` -> 2002
    let out3 = sb.run_with_env(
        &["auth", "info", "--format", "json"],
        &[("IPATOOL_ACCOUNT", "env-acc")],
    );
    assert!(out3.status.success());
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&stdout_str(&out3)).unwrap()["id"],
        "2002"
    );

    // 3. `--account` overrides `IPATOOL_ACCOUNT` -> 3003
    let out2 = sb.run_with_env(
        &["--account", "flag-acc", "auth", "info", "--format", "json"],
        &[("IPATOOL_ACCOUNT", "env-acc")],
    );
    assert!(out2.status.success());
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&stdout_str(&out2)).unwrap()["id"],
        "3003"
    );

    // 4. Subcommand positional argument overrides `--account` AND `IPATOOL_ACCOUNT` -> 4004
    let out1 = sb.run_with_env(
        &[
            "--account",
            "flag-acc",
            "auth",
            "info",
            "pos-acc",
            "--format",
            "json",
        ],
        &[("IPATOOL_ACCOUNT", "env-acc")],
    );
    assert!(out1.status.success());
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&stdout_str(&out1)).unwrap()["id"],
        "4004"
    );

    // Verify positional > `--account` > `IPATOOL_ACCOUNT` on `auth revoke` as well:
    // revokes 4004 while leaving 1001, 2002, and 3003 intact.
    let rev_pos = sb.run_with_env(
        &[
            "--account",
            "flag-acc",
            "auth",
            "revoke",
            "pos-acc",
            "--format",
            "json",
        ],
        &[("IPATOOL_ACCOUNT", "env-acc")],
    );
    assert!(rev_pos.status.success());
    let rev_pos_json: serde_json::Value = serde_json::from_str(&stdout_str(&rev_pos)).unwrap();
    assert_eq!(rev_pos_json["revoked_id"], "4004");
    assert_eq!(rev_pos_json["was_active"], false);
    assert_eq!(
        rev_pos_json["active_account_id"], "1001",
        "revoking a non-active account must still report the unchanged active_account_id"
    );
    assert!(sb.run(&["auth", "info", "flag-acc"]).status.success());
    assert!(sb.run(&["auth", "info", "env-acc"]).status.success());
    assert!(sb.run(&["auth", "info", "act"]).status.success());
    assert!(!sb.run(&["auth", "info", "pos-acc"]).status.success());
}

#[test]
fn completions_scripts_and_hidden_dynamic_account_completer_work_and_never_leak_secrets() {
    let sb = CliSandbox::new("completions");

    // 1. `--help` lists `completions` and hides internal `__complete-accounts`.
    let help_out = sb.run(&["--help"]);
    assert!(help_out.status.success());
    let help_text = stdout_str(&help_out);
    assert!(help_text.contains("completions"));
    assert!(!help_text.contains("__complete-accounts"));

    // 2. `ipatool completions <bash|zsh|fish>` emits dynamic scripts invoking `__complete-accounts`.
    let bash_out = sb.run(&["completions", "bash"]);
    assert!(bash_out.status.success());
    let bash_script = stdout_str(&bash_out);
    assert!(bash_script.contains("__complete-accounts"));
    assert!(bash_script.contains("complete -F _ipatool ipatool"));
    assert!(bash_script.contains("--account"));

    let zsh_out = sb.run(&["completions", "zsh"]);
    assert!(zsh_out.status.success());
    let zsh_script = stdout_str(&zsh_out);
    assert!(zsh_script.starts_with("#compdef ipatool"));
    assert!(zsh_script.contains("__complete-accounts"));
    assert!(zsh_script.contains("_ipatool_accounts"));

    let fish_out = sb.run(&["completions", "fish"]);
    assert!(fish_out.status.success());
    let fish_script = stdout_str(&fish_out);
    assert!(fish_script.contains("__complete-accounts"));
    assert!(fish_script.contains("complete -c ipatool"));

    // 3. `__complete-accounts` with no accounts exits 0 silently without creating files.
    let empty_out = sb.run(&["__complete-accounts"]);
    assert!(empty_out.status.success());
    assert!(stdout_str(&empty_out).is_empty());
    assert!(stderr_str(&empty_out).is_empty());
    assert!(!sb.data_dir().join("accounts.json").exists());

    // 4. `__complete-accounts` with multiple accounts outputs stable sorted aliases + emails
    //    and never leaks passwords or password tokens.
    sb.seed_account(
        "1001",
        "zoe@example.com",
        "Zoe US",
        "143441-1,29",
        Some("us"),
        true,
    );
    sb.seed_account(
        "2002",
        "akira@example.jp",
        "Akira JP",
        "143462-9,29",
        Some("jp"),
        false,
    );
    sb.seed_account(
        "3003",
        "noalias@example.co.uk",
        "No Alias GB",
        "143444-2,29",
        None,
        false,
    );

    let populated_out = sb.run(&["__complete-accounts"]);
    assert!(populated_out.status.success());
    assert!(stderr_str(&populated_out).is_empty());
    let raw = stdout_str(&populated_out);
    assert!(!raw.contains("SECRET_TOKEN_FOR_"));
    assert!(!raw.contains("SECRET_PASSWORD_FOR_"));

    let lines: Vec<&str> = raw.lines().collect();
    assert_eq!(
        lines,
        vec![
            "jp",
            "us",
            "akira@example.jp",
            "noalias@example.co.uk",
            "zoe@example.com",
        ]
    );

    // 5. Corrupt `accounts.json` fails open silently (exit 0, zero stdout/stderr) so shell Tab never breaks.
    std::fs::write(sb.data_dir().join("accounts.json"), b"{corrupt-json").unwrap();
    let corrupt_out = sb.run(&["__complete-accounts"]);
    assert!(corrupt_out.status.success());
    assert!(stdout_str(&corrupt_out).is_empty());
    assert!(stderr_str(&corrupt_out).is_empty());

    // Meanwhile normal CLI account commands (`auth list`) still fail directly on corrupt `accounts.json`.
    let corrupt_list = sb.run(&["auth", "list"]);
    assert!(!corrupt_list.status.success());
}

#[test]
fn auth_login_preflights_alias_conflict_before_password_prompt_and_allows_country_code_alias() {
    let sb = CliSandbox::new("login-alias-preflight");
    // Alice has US storefront (`143441-1,29`) with alias `"work"` (NOT `"us"`).
    sb.seed_account(
        "1001",
        "Alice@Example.com",
        "Alice US",
        "143441-1,29",
        Some("work"),
        true,
    );

    // 1. Conflicting alias `"WORK"` for a different email fails BEFORE password check!
    let conflict = sb.run(&[
        "auth",
        "login",
        "--email",
        "bob@example.com",
        "--alias",
        "WORK",
        "--non-interactive",
    ]);
    assert!(!conflict.status.success());
    let conflict_err = stderr_str(&conflict);
    assert!(
        conflict_err.contains("already in use by Alice@Example.com"),
        "expected immediate alias conflict error, got: {conflict_err}"
    );
    assert!(!conflict_err.contains("password required"));

    // 2. Re-logging into the SAME email (`alice@example.com`) with its own alias `"work"` passes
    //    alias preflight (stopping only at the non-interactive password prompt).
    let same_email = sb.run(&[
        "auth",
        "login",
        "--email",
        "alice@example.com",
        "--alias",
        "work",
        "--non-interactive",
    ]);
    assert!(!same_email.status.success());
    assert!(
        stderr_str(&same_email).contains("password required in non-interactive mode"),
        "same email must pass alias preflight, got: {}",
        stderr_str(&same_email)
    );

    // 3. Passing `--alias us` when Alice is a US account WITHOUT alias `"us"` must NOT be falsely
    //    rejected as a conflict (proves `store.resolve(Some("us"))` is not used).
    let country_alias = sb.run(&[
        "auth",
        "login",
        "--email",
        "bob@example.com",
        "--alias",
        "us",
        "--non-interactive",
    ]);
    assert!(!country_alias.status.success());
    assert!(
        stderr_str(&country_alias).contains("password required in non-interactive mode"),
        "country-code alias 'us' must pass alias preflight, got: {}",
        stderr_str(&country_alias)
    );

    // 4. `ipatool search --help` documents `--country` inheriting active/selected storefront or US.
    let search_help = sb.run(&["search", "--help"]);
    assert!(search_help.status.success());
    let search_help_text = stdout_str(&search_help);
    assert!(search_help_text.contains("--country"));
    assert!(search_help_text.contains("storefront"));
}
