use crate::user_interaction::{ask_for_agreement, ask_for_input, checked_overwrite};
use std::fs;
use std::io::IsTerminal;
use std::path::Path;
use std::sync::{Mutex, MutexGuard};
use trusttunnel::settings::{Settings, TlsHostsSettings};

mod acme;
mod acme_http_server;
mod composer;
mod library_settings;
mod rules_settings;
mod template_settings;
mod tls_hosts_settings;
mod user_interaction;

const MODE_PARAM_NAME: &str = "mode";
const MODE_NON_INTERACTIVE: &str = "non-interactive";
const LISTEN_ADDRESS_PARAM_NAME: &str = "addr";
const CREDENTIALS_PARAM_NAME: &str = "creds";
const HOSTNAME_PARAM_NAME: &str = "host";
const LIBRARY_SETTINGS_FILE_PARAM_NAME: &str = "lib_settings";
const TLS_HOSTS_SETTINGS_FILE_PARAM_NAME: &str = "hosts_settings";
const CERT_TYPE_PARAM_NAME: &str = "cert_type";
const CERT_CHAIN_PATH_PARAM_NAME: &str = "cert_chain_path";
const CERT_KEY_PATH_PARAM_NAME: &str = "cert_key_path";
const ACME_EMAIL_PARAM_NAME: &str = "acme_email";
const ACME_CHALLENGE_PARAM_NAME: &str = "acme_challenge";
const ACME_STAGING_PARAM_NAME: &str = "acme_staging";

#[derive(Clone, Copy, Debug, Ord, PartialOrd, Eq, PartialEq)]
pub enum Mode {
    NonInteractive,
    Interactive,
}

static MODE: Mutex<Mode> = Mutex::new(Mode::Interactive);

pub fn get_mode() -> Mode {
    *MODE.lock().unwrap()
}

#[derive(Default)]
pub struct PredefinedParameters {
    pub listen_address: Option<String>,
    pub credentials: Option<(String, String)>,
    pub hostname: Option<String>,
    pub library_settings_file: Option<String>,
    pub tls_hosts_settings_file: Option<String>,
    pub cert_type: Option<String>,
    pub cert_chain_path: Option<String>,
    pub cert_key_path: Option<String>,
    pub acme_email: Option<String>,
    pub acme_challenge: Option<String>,
    pub acme_staging: bool,
}

lazy_static::lazy_static! {
    pub static ref PREDEFINED_PARAMS: Mutex<PredefinedParameters> = Mutex::default();
}

pub fn get_predefined_params() -> MutexGuard<'static, PredefinedParameters> {
    PREDEFINED_PARAMS.lock().unwrap()
}

pub fn run_from_args(program: &str, args: Vec<String>) -> i32 {
    *MODE.lock().unwrap() = Mode::Interactive;
    *PREDEFINED_PARAMS.lock().unwrap() = PredefinedParameters::default();

    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    let command = clap::Command::new("VPN endpoint setup wizard")
        .bin_name(program.to_string())
        .about("Generate configuration files for TrustTunnel endpoint")
        .after_help(format!(
            r#"EXAMPLES:
    # Interactive setup (recommended for first-time users)
    sudo {program}

    # Non-interactive setup (for scripting/CI)
    sudo {program} -m non-interactive \
        -a 0.0.0.0:443 \
        -c admin:secretpass \
        -n vpn.example.com \
        --lib-settings vpn.toml \
        --hosts-settings hosts.toml

    # After setup, export client configuration:
    sudo ./trusttunnel_endpoint vpn.toml hosts.toml -c admin -a 203.0.113.1

For detailed configuration options, see:
https://github.com/TrustTunnel/TrustTunnel/blob/master/CONFIGURATION.md
"#,
        ))
        .disable_colored_help(false)
        .args(&[
            clap::Arg::new(MODE_PARAM_NAME)
                .short('m')
                .long("mode")
                .action(clap::ArgAction::Set)
                .value_parser(["interactive", MODE_NON_INTERACTIVE])
                .default_value("interactive")
                .help(
                    r#"Available wizard running modes:
    * interactive - set up only the essential without deep diving into details
    * non-interactive - prepare the setup without interacting with a user,
                        requires some parameters set up via command-line arguments
"#,
                ),
            clap::Arg::new(LISTEN_ADDRESS_PARAM_NAME)
                .short('a')
                .long("address")
                .action(clap::ArgAction::Set)
                .value_parser(clap::builder::NonEmptyStringValueParser::new())
                .required_if_eq(MODE_PARAM_NAME, MODE_NON_INTERACTIVE)
                .help(Settings::doc_listen_address()),
            clap::Arg::new(CREDENTIALS_PARAM_NAME)
                .short('c')
                .long("creds")
                .action(clap::ArgAction::Set)
                .value_parser(clap::builder::NonEmptyStringValueParser::new())
                .required_if_eq(MODE_PARAM_NAME, MODE_NON_INTERACTIVE)
                .help(
                    r#"A user credentials formatted as: <username>:<password>.
Required in non-interactive mode."#,
                ),
            clap::Arg::new(HOSTNAME_PARAM_NAME)
                .short('n')
                .long("hostname")
                .action(clap::ArgAction::Set)
                .value_parser(clap::builder::NonEmptyStringValueParser::new())
                .required_if_eq(MODE_PARAM_NAME, MODE_NON_INTERACTIVE)
                .help(
                    r#"A hostname of the certificate for serving TLS connections.
Required in non-interactive mode."#,
                ),
            clap::Arg::new(LIBRARY_SETTINGS_FILE_PARAM_NAME)
                .long("lib-settings")
                .action(clap::ArgAction::Set)
                .value_parser(clap::builder::NonEmptyStringValueParser::new())
                .required_if_eq(MODE_PARAM_NAME, MODE_NON_INTERACTIVE)
                .help("Path to store the library settings file. Required in non-interactive mode."),
            clap::Arg::new(TLS_HOSTS_SETTINGS_FILE_PARAM_NAME)
                .long("hosts-settings")
                .action(clap::ArgAction::Set)
                .value_parser(clap::builder::NonEmptyStringValueParser::new())
                .required_if_eq(MODE_PARAM_NAME, MODE_NON_INTERACTIVE)
                .help(
                    "Path to store the TLS hosts settings file. Required in non-interactive mode.",
                ),
            clap::Arg::new(CERT_TYPE_PARAM_NAME)
                .long("cert-type")
                .action(clap::ArgAction::Set)
                .value_parser(["self-signed", "letsencrypt", "provided"])
                .help("Certificate type: 'self-signed', 'letsencrypt', or 'provided'"),
            clap::Arg::new(CERT_CHAIN_PATH_PARAM_NAME)
                .long("cert-chain-path")
                .action(clap::ArgAction::Set)
                .value_parser(clap::builder::NonEmptyStringValueParser::new())
                .required_if_eq(CERT_TYPE_PARAM_NAME, "provided")
                .help("Path to provided certificate chain (required when --cert-type=provided)"),
            clap::Arg::new(CERT_KEY_PATH_PARAM_NAME)
                .long("cert-key-path")
                .action(clap::ArgAction::Set)
                .value_parser(clap::builder::NonEmptyStringValueParser::new())
                .required_if_eq(CERT_TYPE_PARAM_NAME, "provided")
                .help("Path to provided private key (required when --cert-type=provided)"),
            clap::Arg::new(ACME_EMAIL_PARAM_NAME)
                .long("acme-email")
                .action(clap::ArgAction::Set)
                .value_parser(clap::builder::NonEmptyStringValueParser::new())
                .required_if_eq(CERT_TYPE_PARAM_NAME, "letsencrypt")
                .help("Email address for Let's Encrypt account (required when --cert-type=letsencrypt)"),
            clap::Arg::new(ACME_CHALLENGE_PARAM_NAME)
                .long("acme-challenge")
                .action(clap::ArgAction::Set)
                .value_parser(["http-01"])
                .default_value("http-01")
                .help("ACME challenge method: 'http-01' (dns-01 is only available in interactive mode)"),
            clap::Arg::new(ACME_STAGING_PARAM_NAME)
                .long("acme-staging")
                .action(clap::ArgAction::SetTrue)
                .help("Use Let's Encrypt staging environment (for testing)"),
        ])
        .try_get_matches_from(std::iter::once(program.to_string()).chain(args));
    let args = match command {
        Ok(args) => args,
        Err(error) => {
            let exit_code = error.exit_code();
            let _ = error.print();
            return exit_code;
        }
    };

    *MODE.lock().unwrap() = match args.get_one::<String>(MODE_PARAM_NAME).map(String::as_str) {
        None => Mode::Interactive,
        Some(MODE_NON_INTERACTIVE) => Mode::NonInteractive,
        Some("interactive") => Mode::Interactive,
        _ => unreachable!(),
    };

    if *MODE.lock().unwrap() == Mode::Interactive && !std::io::stdin().is_terminal() {
        eprintln!("Error: Interactive mode requires a terminal (TTY).");
        eprintln!("Please run {program} from a terminal, or use non-interactive mode:");
        eprintln!("  {program} --help");
        return 1;
    }

    if *MODE.lock().unwrap() == Mode::Interactive {
        user_interaction::install_interrupt_handler();
    }

    let credentials = args
        .get_one::<String>(CREDENTIALS_PARAM_NAME)
        .map(|x| x.splitn(2, ':'))
        .and_then(|mut x| x.next().zip(x.next()))
        .map(|(a, b)| (a.to_string(), b.to_string()));
    if let Some((username, password)) = &credentials {
        if username.is_empty() {
            eprintln!("Error: Username cannot be empty");
            return 1;
        }
        if password.is_empty() {
            eprintln!("Error: Password cannot be empty");
            return 1;
        }
    }

    *PREDEFINED_PARAMS.lock().unwrap() = PredefinedParameters {
        listen_address: args.get_one::<String>(LISTEN_ADDRESS_PARAM_NAME).cloned(),
        credentials,
        hostname: args.get_one::<String>(HOSTNAME_PARAM_NAME).cloned(),
        library_settings_file: args
            .get_one::<String>(LIBRARY_SETTINGS_FILE_PARAM_NAME)
            .cloned(),
        tls_hosts_settings_file: args
            .get_one::<String>(TLS_HOSTS_SETTINGS_FILE_PARAM_NAME)
            .cloned(),
        cert_type: args.get_one::<String>(CERT_TYPE_PARAM_NAME).cloned(),
        cert_chain_path: args.get_one::<String>(CERT_CHAIN_PATH_PARAM_NAME).cloned(),
        cert_key_path: args.get_one::<String>(CERT_KEY_PATH_PARAM_NAME).cloned(),
        acme_email: args.get_one::<String>(ACME_EMAIL_PARAM_NAME).cloned(),
        acme_challenge: args.get_one::<String>(ACME_CHALLENGE_PARAM_NAME).cloned(),
        acme_staging: args.get_flag(ACME_STAGING_PARAM_NAME),
    };

    println!("Welcome to the setup wizard");

    let library_settings_path = find_existent_settings::<Settings>(".")
        .and_then(|fname| {
            ask_for_agreement(&format!("Use the existing library settings {}?", fname))
                .then_some(fname)
        })
        .or_else(|| {
            println!("Let's build the library settings");
            let built = library_settings::build();
            println!("The library settings are successfully built\n");

            let path = get_predefined_params()
                .library_settings_file
                .clone()
                .unwrap_or_else(|| {
                    ask_for_input::<String>(
                        "Path to a file to store the library settings",
                        Some("vpn.toml".into()),
                    )
                });
            if checked_overwrite(&path, "Overwrite the existing library settings file?") {
                let rules_path = rules_path_for_settings(built.rules_path, Path::new(&path))
                    .expect("Couldn't resolve the rules file path");
                let doc = composer::compose_document(
                    &built.settings,
                    &built.credentials_path,
                    &rules_path,
                );
                fs::write(&path, doc).expect("Couldn't write the library settings to a file");
            }
            Some(path)
        });

    let (hosts_settings_path, cert_path, key_path) =
        find_existent_settings::<TlsHostsSettings>(".")
            .and_then(|fname| {
                ask_for_agreement(&format!("Use the existing TLS hosts settings {}?", fname))
                    .then_some((fname, None, None))
            })
            .or_else(|| {
                println!("Let's build the TLS hosts settings");
                let result = tls_hosts_settings::build();
                println!("The TLS hosts settings are successfully built\n");

                let path = get_predefined_params()
                    .tls_hosts_settings_file
                    .clone()
                    .unwrap_or_else(|| {
                        ask_for_input::<String>(
                            "Path to a file to store the TLS hosts settings",
                            Some("hosts.toml".into()),
                        )
                    });
                if checked_overwrite(&path, "Overwrite the existing TLS hosts settings file?") {
                    fs::write(
                        &path,
                        toml::ser::to_string(&result.settings)
                            .expect("Couldn't serialize the TLS hosts settings"),
                    )
                    .expect("Couldn't write the TLS hosts settings to a file");
                }
                Some((path, Some(result.cert_path), Some(result.key_path)))
            })
            .map(|(p, c, k)| (Some(p), c, k))
            .unwrap_or((None, None, None));

    if let (Some(l), Some(h)) = (library_settings_path, hosts_settings_path) {
        print_setup_complete_summary(&l, &h, cert_path.as_deref(), key_path.as_deref());
    } else {
        println!("To see the full set of available options, run the following command:");
        println!("\ttrusttunnel_endpoint -h");
    }

    0
}

fn rules_path_for_settings(rules_path: String, settings_path: &Path) -> std::io::Result<String> {
    let settings_dir = settings_path
        .parent()
        .filter(|dir| !dir.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    if Path::new(&rules_path).is_absolute()
        || std::path::absolute(settings_dir)? == std::env::current_dir()?
    {
        return Ok(rules_path);
    }
    std::path::absolute(rules_path)?
        .into_os_string()
        .into_string()
        .map_err(|_| {
            std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "rules file path is not UTF-8",
            )
        })
}

fn print_setup_complete_summary(
    lib_settings_path: &str,
    hosts_settings_path: &str,
    cert_path: Option<&str>,
    key_path: Option<&str>,
) {
    println!();
    println!("═══════════════════════════════════════════════════════════════");
    println!("                    Setup Complete!");
    println!("═══════════════════════════════════════════════════════════════");
    println!();
    println!("Configuration files created:");
    println!(
        "  • {}          - Main endpoint settings",
        lib_settings_path
    );
    println!("  • {}    - TLS host configuration", hosts_settings_path);
    println!(
        "  • {}  - User credentials",
        library_settings::DEFAULT_CREDENTIALS_PATH
    );
    if let Some(cert) = cert_path {
        println!("  • {}    - TLS certificate", cert);
    }
    if let Some(key) = key_path {
        println!("  • {}     - TLS private key", key);
    }
    println!();
    println!("───────────────────────────────────────────────────────────────");
    println!("                      Next Steps");
    println!("───────────────────────────────────────────────────────────────");
    println!();
    println!("1. Start the endpoint:");
    println!(
        "   ./trusttunnel_endpoint {} {}",
        lib_settings_path, hosts_settings_path
    );
    println!();
    println!("2. Export client configuration (replace <username> and <address>):");
    println!(
        "   ./trusttunnel_endpoint {} {} -c <username> -a <address>",
        lib_settings_path, hosts_settings_path
    );
    println!("   where <address> is ip, ip:port, domain, or domain:port");
    println!();
    println!("3. Use the exported config with:");
    println!(
        "   • TrustTunnel CLI Client - Pass to trusttunnel_client --setup-wizard --endpoint_config"
    );
    println!("   • TrustTunnel Flutter Client - Enter the config manually");
    println!();
    const CONFIG_URL: &str =
        "https://github.com/TrustTunnel/TrustTunnel/blob/master/CONFIGURATION.md";
    println!(
        "See \x1b]8;;{}\x1b\\{}\x1b]8;;\x1b\\ for advanced settings.",
        CONFIG_URL, CONFIG_URL
    );
    println!("═══════════════════════════════════════════════════════════════");
}

fn find_existent_settings<T: serde::de::DeserializeOwned>(path: &str) -> Option<String> {
    (get_mode() != Mode::NonInteractive)
        .then(|| {
            fs::read_dir(path)
                .ok()?
                .filter_map(Result::ok)
                .filter(|entry| {
                    entry
                        .metadata()
                        .map(|meta| meta.is_file())
                        .unwrap_or_default()
                })
                .filter_map(|entry| entry.file_name().into_string().ok())
                .filter_map(|fname| fs::read_to_string(&fname).ok().zip(Some(fname)))
                .find_map(|(content, fname)| toml::from_str::<T>(&content).map(|_| fname).ok())
        })
        .flatten()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rules_path_follows_the_location_of_the_settings_file() {
        let cwd = std::env::current_dir().unwrap();
        let relative = "rules.toml".to_string();
        let absolute = cwd.join(&relative);
        assert_eq!(
            rules_path_for_settings(relative.clone(), Path::new("vpn.toml")).unwrap(),
            relative
        );
        assert_eq!(
            rules_path_for_settings(relative, Path::new("config/vpn.toml")).unwrap(),
            absolute.to_str().unwrap()
        );
        assert_eq!(
            rules_path_for_settings(
                absolute.to_str().unwrap().to_string(),
                Path::new("config/vpn.toml")
            )
            .unwrap(),
            absolute.to_str().unwrap()
        );
    }

    #[test]
    fn help_exits_successfully() {
        let code = run_from_args(
            "trusttunnel_endpoint --setup-wizard",
            vec!["--help".to_string()],
        );
        assert_eq!(code, 0);
    }

    #[test]
    fn invalid_mode_returns_nonzero() {
        let code = run_from_args(
            "trusttunnel_endpoint --setup-wizard",
            vec!["--mode".to_string(), "invalid".to_string()],
        );
        assert_ne!(code, 0);
    }
}
