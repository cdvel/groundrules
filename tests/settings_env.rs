use std::fs;

use groundrules::baseline;
use groundrules::claude::{self, Paths};
use groundrules::finding::{AFTER_TRUST, Confidence, Persona, Severity};
use groundrules::report::{self, Counts};
use groundrules::style::Style;
use serde_json::{Value, json};

fn setup() -> (tempfile::TempDir, Paths) {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let home = root.join("home");
    let project = root.join("project");
    let managed = root.join("managed");
    fs::create_dir_all(home.join(".claude")).unwrap();
    fs::create_dir_all(project.join(".claude")).unwrap();
    fs::create_dir_all(project.join(".git")).unwrap();
    fs::create_dir_all(managed.join("managed-settings.d")).unwrap();
    let paths = Paths::for_home(&home, &project, Some(managed)).unwrap();
    (tmp, paths)
}

#[test]
fn env_secrets_report_every_file_including_shadowed_and_untrusted_overrides() {
    let (_tmp, paths) = setup();
    let user = paths.config_dir.join("settings.json");
    let project = paths.project.join(".claude/settings.json");
    let local = paths.project.join(".claude/settings.local.json");
    let managed = paths.managed_dir.join("managed-settings.json");
    let team = paths.managed_dir.join("managed-settings.d/10-team.json");
    fs::write(
        &user,
        r#"{"env": {
  "OPENAI_API_KEY": "literal",
  "OLD_SECRET": "still-in-user-settings",
  "CLAUDE_CODE_MAX_OUTPUT_TOKENS": "64000",
  "MAX_THINKING_TOKENS": "10000",
  "MAX_MCP_OUTPUT_TOKENS": "50000",
  "CLAUDE_CODE_API_KEY_HELPER_TTL_MS": "300000",
  "GOOGLE_APPLICATION_CREDENTIALS": "/path/to/creds.json",
  "AWS_SHARED_CREDENTIALS_FILE": "~/.aws/credentials"
}}"#,
    )
    .unwrap();
    fs::write(
        &project,
        r#"{"env": {
  "GITHUB_TOKEN": "literal",
  "OLD_SECRET": "${OLD_SECRET}",
  "DB_PASSWORD": "committed-password",
  "MY_SECRET": "literal"
}}"#,
    )
    .unwrap();
    fs::write(&local, r#"{"env":{"DB_PASSWORD":"${DB_PASSWORD}"}}"#).unwrap();
    fs::write(&managed, r#"{"env":{"AUTHORIZATION":"literal"}}"#).unwrap();
    fs::write(&team, r#"{"env":{"AWS_CREDENTIAL":"literal"}}"#).unwrap();

    let r = claude::resolve(paths);
    let findings = claude::rules::check(&r);
    let secrets: Vec<_> = findings
        .iter()
        .filter(|f| f.rule.id == "env-plaintext-secret")
        .collect();
    let expected = [
        ("OLD_SECRET", &user, 3, ""),
        ("OPENAI_API_KEY", &user, 2, ""),
        ("DB_PASSWORD", &project, 4, AFTER_TRUST),
        ("GITHUB_TOKEN", &project, 2, AFTER_TRUST),
        ("MY_SECRET", &project, 5, AFTER_TRUST),
        ("AUTHORIZATION", &managed, 1, ""),
        ("AWS_CREDENTIAL", &team, 1, ""),
    ];
    assert_eq!(secrets.len(), expected.len());
    let json: Value =
        serde_json::from_str(&report::json(&r.paths.project, &secrets, Counts::default())).unwrap();
    let sarif: Value = serde_json::from_str(&report::sarif(&r.paths.project, &secrets)).unwrap();
    for (i, (name, path, line, note)) in expected.into_iter().enumerate() {
        let f = secrets[i];
        assert_eq!(f.rule.severity, Severity::High);
        assert_eq!(f.rule.confidence, Confidence::Medium);
        assert!(f.visible(Persona::Regular));
        assert_eq!(f.path.as_ref(), Some(path));
        assert_eq!(f.key.as_ref().unwrap(), &format!("env.{name}"));
        assert_eq!(f.detail, format!("env.{name}{note}"));
        assert_eq!(json["findings"][i]["line"], line);
        let location = &sarif["runs"][0]["results"][i]["locations"][0]["physicalLocation"];
        assert_eq!(location["region"]["startLine"], line);
    }
}

#[test]
fn env_values_stay_out_of_all_findings_and_reports() {
    let (_tmp, paths) = setup();
    let trust = json!({
        "projects": { (paths.project.to_str().unwrap()): { "hasTrustDialogAccepted": true } }
    });
    fs::write(&paths.claude_json, trust.to_string()).unwrap();
    fs::write(
        paths.project.join(".claude/settings.json"),
        r#"{"env": {
  "github_token": "private-literal",
  "CUSTOM": "Bearer private-token",
  "HTTPS_PROXY": "Bearer private-proxy",
  "GITHUB_TOKEN": "${GITHUB_TOKEN}",
  "AUTHORIZATION": "Bearer ${TOKEN}",
  "EMPTY_SECRET": "",
  "NODE_ENV": "production"
}}"#,
    )
    .unwrap();
    let r = claude::resolve(paths);
    let findings = claude::rules::check(&r);
    let details: Vec<_> = findings
        .iter()
        .filter(|f| f.rule.id == "env-plaintext-secret")
        .map(|f| f.detail.as_str())
        .collect();
    assert_eq!(
        details,
        ["env.CUSTOM", "env.HTTPS_PROXY", "env.github_token"]
    );
    assert!(findings.iter().any(|f| f.rule.id == "repo-env-redirect"));
    let shown: Vec<_> = findings.iter().collect();
    let counts = Counts::default();
    for output in [
        format!("{findings:?}"),
        claude::audit::render(&r.paths, &shown, counts, Style::PLAIN),
        report::json(&r.paths.project, &shown, counts),
        report::sarif(&r.paths.project, &shown),
        baseline::write(&shown, &|p| r.paths.display(p)),
    ] {
        assert!(!output.contains("private-"));
    }
}
