use std::path::Path;
use std::process::Command;

fn endpoint() -> Command {
    Command::new(env!("CARGO_BIN_EXE_trusttunnel_endpoint"))
}

fn run_setup_wizard(dir: &Path, library_settings: &str) {
    let output = endpoint()
        .current_dir(dir)
        .args([
            "--setup-wizard",
            "-m",
            "non-interactive",
            "-a",
            "127.0.0.1:443",
            "-c",
            "user:password",
            "-n",
            "vpn.example.com",
            "--lib-settings",
            library_settings,
            "--hosts-settings",
            "hosts.toml",
            "--cert-type",
            "self-signed",
        ])
        .output()
        .expect("run endpoint");

    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn setup_wizard_help_is_dispatched() {
    let output = endpoint()
        .args(["--setup-wizard", "--help"])
        .output()
        .expect("run endpoint");

    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("Usage: trusttunnel_endpoint --setup-wizard"));
}

#[test]
fn endpoint_help_does_not_require_settings() {
    let output = endpoint().arg("--help").output().expect("run endpoint");

    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("Usage: trusttunnel_endpoint"));
    assert!(stdout.contains("--setup-wizard"));
}

#[test]
fn setup_wizard_noninteractive_generates_configs() {
    let temp = std::env::temp_dir().join(format!(
        "trusttunnel-endpoint-setup-wizard-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("system time")
            .as_nanos()
    ));
    std::fs::create_dir_all(&temp).expect("create temp dir");

    run_setup_wizard(&temp, "vpn.toml");

    for path in [
        "vpn.toml",
        "hosts.toml",
        "credentials.toml",
        "rules.toml",
        "certs/cert.pem",
        "certs/key.pem",
    ] {
        assert!(temp.join(path).exists(), "missing {path}");
    }

    std::fs::remove_dir_all(&temp).ok();
}

#[test]
fn setup_wizard_with_nested_settings_can_be_relocated() {
    let dir = tempfile::tempdir().unwrap();
    let original = dir.path().join("original");
    std::fs::create_dir_all(original.join("config")).unwrap();
    run_setup_wizard(&original, "config/vpn.toml");
    assert!(original.join("config/rules.toml").is_file());
    assert!(!original.join("rules.toml").exists());
    let settings = std::fs::read_to_string(original.join("config/vpn.toml")).unwrap();
    let settings: toml::Value = toml::from_str(&settings).unwrap();
    assert_eq!(settings["rules_file"].as_str(), Some("rules.toml"));

    let moved = dir.path().join("moved");
    std::fs::rename(&original, &moved).unwrap();

    let output = endpoint()
        .current_dir(&moved)
        .args([
            "config/vpn.toml",
            "hosts.toml",
            "-c",
            "user",
            "-a",
            "127.0.0.1:443",
            "-f",
            "toml",
        ])
        .output()
        .expect("export client config");
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn invalid_rules_file_fails_startup_closed() {
    let temp = std::env::temp_dir().join(format!(
        "trusttunnel-endpoint-invalid-rules-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("system time")
            .as_nanos()
    ));
    std::fs::create_dir_all(&temp).expect("create temp dir");
    let settings_path = temp.join("vpn.toml");
    let hosts_path = temp.join("hosts.toml");
    let rules_path = temp.join("rules.toml");
    std::fs::write(
        &settings_path,
        format!(
            "listen_address = \"127.0.0.1:8443\"\nrules_file = \"{}\"\n[listen_protocols]\n",
            rules_path.display()
        ),
    )
    .expect("write settings");
    std::fs::write(&hosts_path, "").expect("write hosts");
    std::fs::write(
        &rules_path,
        "[[rule]]\ncidr = \"not-a-cidr\"\naction = \"deny\"\n",
    )
    .expect("write rules");

    let output = endpoint()
        .args([
            settings_path.to_str().unwrap(),
            hosts_path.to_str().unwrap(),
        ])
        .output()
        .expect("run endpoint");

    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!stderr.contains("panicked"), "stderr: {stderr}");
    assert!(
        stderr.contains("couldn't parse settings file"),
        "stderr: {stderr}"
    );
    assert!(stderr.contains("Invalid rules file"), "stderr: {stderr}");

    std::fs::remove_dir_all(&temp).ok();
}

#[test]
fn missing_rules_file_fails_startup() {
    let temp = std::env::temp_dir().join(format!(
        "trusttunnel-endpoint-missing-rules-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("system time")
            .as_nanos()
    ));
    std::fs::create_dir_all(&temp).expect("create temp dir");
    let settings_path = temp.join("vpn.toml");
    let hosts_path = temp.join("hosts.toml");
    let missing_rules = temp.join("missing-rules.toml");
    std::fs::write(
        &settings_path,
        format!(
            "listen_address = \"127.0.0.1:8443\"\nrules_file = \"{}\"\n[listen_protocols]\n",
            missing_rules.display()
        ),
    )
    .expect("write settings");
    std::fs::write(&hosts_path, "").expect("write hosts");

    let output = endpoint()
        .args([
            settings_path.to_str().unwrap(),
            hosts_path.to_str().unwrap(),
        ])
        .output()
        .expect("run endpoint");

    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!stderr.contains("panicked"), "stderr: {stderr}");
    assert!(stderr.contains("missing-rules.toml"), "stderr: {stderr}");

    std::fs::remove_dir_all(&temp).ok();
}

#[test]
fn generate_prefix_creates_missing_rules_file_resolved_from_settings_dir() {
    let root = std::env::temp_dir().join(format!(
        "trusttunnel-endpoint-generate-rules-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("system time")
            .as_nanos()
    ));
    let config_dir = root.join("config");
    let other_cwd = root.join("cwd");
    std::fs::create_dir_all(&config_dir).expect("create config dir");
    std::fs::create_dir_all(&other_cwd).expect("create cwd dir");

    run_setup_wizard(&config_dir, "vpn.toml");

    let settings_path = config_dir.join("vpn.toml");
    let hosts_path = config_dir.join("hosts.toml");
    let rules_path = config_dir.join("rules.toml");
    let credentials_path = config_dir.join("credentials.toml");
    let cert_path = config_dir.join("certs/cert.pem");
    let key_path = config_dir.join("certs/key.pem");

    let settings = std::fs::read_to_string(&settings_path).expect("read vpn.toml");
    let settings = settings.replace(
        "credentials_file = \"credentials.toml\"",
        &format!("credentials_file = \"{}\"", credentials_path.display()),
    );
    std::fs::write(&settings_path, settings).expect("write vpn.toml");

    let hosts = std::fs::read_to_string(&hosts_path).expect("read hosts.toml");
    let hosts = hosts
        .replace("certs/cert.pem", &cert_path.display().to_string())
        .replace("certs/key.pem", &key_path.display().to_string());
    std::fs::write(&hosts_path, hosts).expect("write hosts.toml");

    std::fs::remove_file(&rules_path).expect("remove generated rules.toml");
    let decoy_rules = other_cwd.join("rules.toml");
    std::fs::write(&decoy_rules, "[[rule]\naction = \"deny\"\n").expect("write decoy rules");

    let failed = endpoint()
        .current_dir(&other_cwd)
        .arg(&settings_path)
        .args([
            "missing-hosts.toml",
            "-c",
            "user",
            "-a",
            "127.0.0.1:443",
            "--generate-client-random-prefix",
        ])
        .output()
        .expect("run endpoint with a missing hosts file");
    assert!(!failed.status.success());
    assert!(String::from_utf8_lossy(&failed.stderr)
        .contains("Couldn't read the TLS hosts settings file"));
    assert!(!rules_path.exists());

    let output = endpoint()
        .current_dir(&other_cwd)
        .args([
            settings_path.to_str().unwrap(),
            hosts_path.to_str().unwrap(),
            "-c",
            "user",
            "-a",
            "127.0.0.1:443",
            "-f",
            "toml",
            "--generate-client-random-prefix",
        ])
        .output()
        .expect("run endpoint");

    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("Added allow rule"), "stderr: {stderr}");

    let created_rules = std::fs::read_to_string(&rules_path).expect("read created rules.toml");
    assert!(created_rules.contains("[[rule]]"), "rules: {created_rules}");
    assert!(
        created_rules.contains("client_random_prefix ="),
        "rules: {created_rules}"
    );
    assert!(
        created_rules.contains("action = \"allow\""),
        "rules: {created_rules}"
    );
    assert_eq!(
        std::fs::read_to_string(&decoy_rules).unwrap(),
        "[[rule]\naction = \"deny\"\n"
    );

    std::fs::remove_dir_all(&root).ok();
}

#[cfg(unix)]
#[test]
fn non_utf8_argument_is_not_a_panic() {
    use std::os::unix::ffi::OsStrExt;

    let output = endpoint()
        .arg(std::ffi::OsStr::from_bytes(b"\xff"))
        .output()
        .expect("run endpoint");

    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!stderr.contains("panicked"), "stderr: {stderr}");
}
