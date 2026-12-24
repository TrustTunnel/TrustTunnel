use log::{debug, error, info, warn, LevelFilter};
use std::io::{Read, Seek, Write};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::Arc;
use tokio::signal;
use toml_edit::{Document, Item, Table};
use trusttunnel::authentication::registry_based::RegistryBasedAuthenticator;
use trusttunnel::authentication::Authenticator;
use trusttunnel::client_config;
use trusttunnel::client_random_prefix::{self, GeneratorParams};
use trusttunnel::core::Core;
use trusttunnel::rules::RulesEngine;
use trusttunnel::settings::Settings;
use trusttunnel::shutdown::Shutdown;
use trusttunnel::{log_utils, settings, utils};

const VERSION_STRING: &str = env!("TRUSTTUNNEL_VERSION");
const VERSION_PARAM_NAME: &str = "v_e_r_s_i_o_n_do_not_change_this_name_it_will_break";
const SETUP_WIZARD_PARAM_NAME: &str = "setup-wizard";
const LOG_LEVEL_PARAM_NAME: &str = "log_level";
const LOG_FILE_PARAM_NAME: &str = "log_file";
const SETTINGS_PARAM_NAME: &str = "settings";
const TLS_HOSTS_SETTINGS_PARAM_NAME: &str = "tls_hosts_settings";
const CLIENT_CONFIG_PARAM_NAME: &str = "client_config";
const ADDRESS_PARAM_NAME: &str = "address";
const CUSTOM_SNI_PARAM_NAME: &str = "custom_sni";
const CLIENT_RANDOM_PREFIX_PARAM_NAME: &str = "client_random_prefix";
const CLIENT_RANDOM_AUTH_KEY_PARAM_NAME: &str = "client_random_auth_key";
const GENERATE_CLIENT_RANDOM_PREFIX_PARAM_NAME: &str = "generate_client_random_prefix";
const PREFIX_LENGTH_PARAM_NAME: &str = "prefix_length";
const PREFIX_PERCENT_PARAM_NAME: &str = "prefix_percent";
const PREFIX_MASK_PARAM_NAME: &str = "prefix_mask";
const FORMAT_PARAM_NAME: &str = "format";
const NAME_PARAM_NAME: &str = "name";
const DNS_UPSTREAM_PARAM_NAME: &str = "dns_upstream";
const SUBSCRIPTION_URL_PARAM_NAME: &str = "subscription_url";
const SUBSCRIPTION_ONLY_PARAM_NAME: &str = "subscription_only";
const TLS_PROFILE_PARAM_NAME: &str = "tls_profile";
const SENTRY_DSN_PARAM_NAME: &str = "sentry_dsn";
const THREADS_NUM_PARAM_NAME: &str = "threads_num";
const TRUSTTUNNEL_QR_URL: &str = "https://trusttunnel.org/qr.html";

#[cfg(unix)]
fn increase_fd_limit() {
    use nix::sys::resource::{getrlimit, setrlimit, Resource};
    let max_rlim = 65536;

    let (soft, hard) = match getrlimit(Resource::RLIMIT_NOFILE) {
        Ok(limits) => limits,
        Err(err) => {
            warn!("Failed to get file descriptor limit: {}", err);
            return;
        }
    };

    let target_limit = std::cmp::min(hard, max_rlim);
    if soft >= target_limit {
        debug!(
            "File descriptor limit is already {} (target: {})",
            soft, target_limit
        );
        return;
    }

    if let Err(err) = setrlimit(Resource::RLIMIT_NOFILE, target_limit, hard) {
        warn!(
            "Failed to increase file descriptor limit from {} to {}: {}",
            soft, target_limit, err
        );
        return;
    }

    debug!(
        "Successfully increased file descriptor limit to {}",
        target_limit
    );
}

#[cfg(not(unix))]
fn increase_fd_limit() {}

fn main() {
    let mut args = std::env::args_os();
    let _program = args.next();
    if args.next().as_deref() == Some(std::ffi::OsStr::new("--setup-wizard")) {
        let wizard_args = args
            .map(std::ffi::OsString::into_string)
            .collect::<Result<Vec<_>, _>>();
        let wizard_args = match wizard_args {
            Ok(args) => args,
            Err(_) => {
                eprintln!("Setup wizard arguments must be valid UTF-8.");
                std::process::exit(2);
            }
        };
        let code = trusttunnel_endpoint_tools::run_from_args(
            "trusttunnel_endpoint --setup-wizard",
            wizard_args,
        );
        std::process::exit(code);
    }

    let args = clap::Command::new("VPN endpoint")
        .args(&[
            // Built-in version parameter handling is deficient in that it
            // outputs `<program name> <version>` instead of just `<version>`
            // and also uses `-V` instead of `-v` as the shorthand.
            clap::Arg::new(VERSION_PARAM_NAME)
                .short('v')
                .long("version")
                .action(clap::ArgAction::SetTrue)
                .help("Print the version of this software and exit"),
            clap::Arg::new(SETUP_WIZARD_PARAM_NAME)
                .long("setup-wizard")
                .action(clap::ArgAction::SetTrue)
                .help("Run the setup wizard and exit (must be the first argument)"),
            clap::Arg::new(LOG_LEVEL_PARAM_NAME)
                .short('l')
                .long("loglvl")
                .action(clap::ArgAction::Set)
                .value_parser(["info", "debug", "trace"])
                .default_value("info")
                .help("Logging level"),
            clap::Arg::new(LOG_FILE_PARAM_NAME)
                .long("logfile")
                .action(clap::ArgAction::Set)
                .help("File path for storing logs. If not specified, the logs are printed to stdout"),
            clap::Arg::new(SENTRY_DSN_PARAM_NAME)
                .long(SENTRY_DSN_PARAM_NAME)
                .action(clap::ArgAction::Set)
                .help("Sentry DSN (see https://docs.sentry.io/product/sentry-basics/dsn-explainer/ for details)"),
            clap::Arg::new(THREADS_NUM_PARAM_NAME)
                .long("jobs")
                .action(clap::ArgAction::Set)
                .value_parser(clap::value_parser!(usize))
                .help("The number of worker threads. If not specified, set to the number of CPUs on the machine."),
            clap::Arg::new(SETTINGS_PARAM_NAME)
                .action(clap::ArgAction::Set)
                .required_unless_present_any([VERSION_PARAM_NAME, SETUP_WIZARD_PARAM_NAME])
                .help("Path to a settings file"),
            clap::Arg::new(TLS_HOSTS_SETTINGS_PARAM_NAME)
                .action(clap::ArgAction::Set)
                .required_unless_present_any([VERSION_PARAM_NAME, SETUP_WIZARD_PARAM_NAME])
                .help("Path to a file containing TLS hosts settings. Sending SIGHUP to the process causes reloading the settings."),
            clap::Arg::new(CLIENT_CONFIG_PARAM_NAME)
                .action(clap::ArgAction::Set)
                .short('c')
                .long("client_config")
                .value_names(["client_name"])
                .help("Print the endpoint config for specified client and exit."),
            clap::Arg::new(ADDRESS_PARAM_NAME)
                .action(clap::ArgAction::Append)
                .requires(CLIENT_CONFIG_PARAM_NAME)
                .short('a')
                .long("address")
                .help("Endpoint address to be added to client's config. Accepts ip, ip:port, domain, or domain:port. Optional when [subscription] is enabled in vpn.toml: the subscription address is used as the fallback."),
            clap::Arg::new(CUSTOM_SNI_PARAM_NAME)
                .action(clap::ArgAction::Set)
                .requires(CLIENT_CONFIG_PARAM_NAME)
                .short('s')
                .long("custom-sni")
                .help("Custom SNI override for client connection. Must match an allowed_sni in hosts.toml."),
            clap::Arg::new(CLIENT_RANDOM_PREFIX_PARAM_NAME)
                .action(clap::ArgAction::Set)
                .requires(CLIENT_CONFIG_PARAM_NAME)
                .short('r')
                .long("client-random-prefix")
                .help("TLS client random hex prefix for connection filtering. Must have a corresponding rule in rules.toml."),
            clap::Arg::new(CLIENT_RANDOM_AUTH_KEY_PARAM_NAME)
                .action(clap::ArgAction::Set)
                .requires(CLIENT_CONFIG_PARAM_NAME)
                .long("client-random-auth-key")
                .conflicts_with(CLIENT_RANDOM_PREFIX_PARAM_NAME)
                .conflicts_with(GENERATE_CLIENT_RANDOM_PREFIX_PARAM_NAME)
                .help("TLS client random auth key (hex). Derives full client_random via HKDF+AES. Must have a corresponding rule with client_random_auth_key in rules.toml."),
            clap::Arg::new(GENERATE_CLIENT_RANDOM_PREFIX_PARAM_NAME)
                .action(clap::ArgAction::SetTrue)
                .requires(CLIENT_CONFIG_PARAM_NAME)
                .long("generate-client-random-prefix")
                .conflicts_with(CLIENT_RANDOM_PREFIX_PARAM_NAME)
                .help("Generate a new TLS client random prefix for connection filtering and use it in the exported client config."),
            clap::Arg::new(PREFIX_LENGTH_PARAM_NAME)
                .action(clap::ArgAction::Set)
                .requires(GENERATE_CLIENT_RANDOM_PREFIX_PARAM_NAME)
                .long("prefix-length")
                .value_parser(clap::value_parser!(usize))
                .default_value("4")
                .help("Generated client random prefix length in bytes."),
            clap::Arg::new(PREFIX_PERCENT_PARAM_NAME)
                .action(clap::ArgAction::Set)
                .requires(GENERATE_CLIENT_RANDOM_PREFIX_PARAM_NAME)
                .long("prefix-percent")
                .value_parser(clap::value_parser!(u8))
                .default_value("70")
                .help("Percentage of one bits in the generated client random mask."),
            clap::Arg::new(PREFIX_MASK_PARAM_NAME)
                .action(clap::ArgAction::Set)
                .requires(GENERATE_CLIENT_RANDOM_PREFIX_PARAM_NAME)
                .long("prefix-mask")
                .conflicts_with_all([PREFIX_LENGTH_PARAM_NAME, PREFIX_PERCENT_PARAM_NAME])
                .help("Explicit mask for generated client random prefix in hex format."),
            clap::Arg::new(FORMAT_PARAM_NAME)
                .action(clap::ArgAction::Set)
                .requires(CLIENT_CONFIG_PARAM_NAME)
                .short('f')
                .long("format")
                .value_parser(["toml", "deeplink"])
                .default_value("deeplink")
                .help("Output format for client configuration: 'deeplink' produces tt://? URI, 'toml' produces traditional config file"),
            clap::Arg::new(NAME_PARAM_NAME)
                .action(clap::ArgAction::Set)
                .requires(CLIENT_CONFIG_PARAM_NAME)
                .short('n')
                .long("name")
                .help("Human-readable server display name for the client configuration."),
            clap::Arg::new(DNS_UPSTREAM_PARAM_NAME)
                .action(clap::ArgAction::Append)
                .requires(CLIENT_CONFIG_PARAM_NAME)
                .short('d')
                .long("dns-upstream")
                .help("DNS upstream address to include in the client configuration. Can be specified multiple times."),
            clap::Arg::new(SUBSCRIPTION_URL_PARAM_NAME)
                .action(clap::ArgAction::Set)
                .requires(CLIENT_CONFIG_PARAM_NAME)
                .long("subscription-url")
                .help("Override the subscription base URL (host and path only) in the exported client config. Credentials are always appended from credentials.toml."),
            clap::Arg::new(SUBSCRIPTION_ONLY_PARAM_NAME)
                .action(clap::ArgAction::SetTrue)
                .requires(CLIENT_CONFIG_PARAM_NAME)
                .long("subscription-only")
                .help("With --format deeplink, export a minimal deep link that contains only the subscription URL (no static connection parameters). Requires [subscription] to be enabled in vpn.toml and the subscription host certificate to be verifiable by system CAs."),
            clap::Arg::new(TLS_PROFILE_PARAM_NAME)
                .action(clap::ArgAction::Set)
                .requires(CLIENT_CONFIG_PARAM_NAME)
                .long("tls-profile")
                .help("TLS ClientHello fingerprint profile for the exported client config. Omitted when not specified; clients then use the default."),
        ])
        .disable_version_flag(true)
        .get_matches();

    if args.get_flag(SETUP_WIZARD_PARAM_NAME) {
        eprintln!("--setup-wizard must be the first argument");
        std::process::exit(1);
    }

    if args.contains_id(VERSION_PARAM_NAME)
        && Some(true) == args.get_one::<bool>(VERSION_PARAM_NAME).copied()
    {
        println!("{}", VERSION_STRING);
        return;
    }

    #[cfg(feature = "tracing")]
    console_subscriber::init();

    let _guard = args.get_one::<String>(SENTRY_DSN_PARAM_NAME).map(|x| {
        sentry::init((
            x.clone(),
            sentry::ClientOptions {
                release: sentry::release_name!(),
                ..Default::default()
            },
        ))
    });

    let _guard = log_utils::LogFlushGuard;
    log::set_logger(match args.get_one::<String>(LOG_FILE_PARAM_NAME) {
        None => log_utils::make_stdout_logger(),
        Some(file) => log_utils::make_file_logger(file).expect("Couldn't open the logging file"),
    })
    .expect("Couldn't set logger");

    log::set_max_level(
        match args
            .get_one::<String>(LOG_LEVEL_PARAM_NAME)
            .map(String::as_str)
        {
            None => LevelFilter::Info,
            Some("info") => LevelFilter::Info,
            Some("debug") => LevelFilter::Debug,
            Some("trace") => LevelFilter::Trace,
            Some(x) => panic!("Unexpected log level: {}", x),
        },
    );

    increase_fd_limit();

    let settings_path = args.get_one::<String>(SETTINGS_PARAM_NAME).unwrap();
    let (settings_contents, settings_file) =
        read_settings_file(settings_path).unwrap_or_else(|e| {
            eprintln!(
                "Error: couldn't read settings file '{}': {}",
                settings_path, e
            );
            std::process::exit(1);
        });

    let generate_prefix = args.get_flag(GENERATE_CLIENT_RANDOM_PREFIX_PARAM_NAME);
    let (settings, rules_file) = parse_settings(
        &settings_contents,
        Path::new(settings_path),
        generate_prefix,
    )
    .unwrap_or_else(|e| {
        eprintln!(
            "Error: couldn't parse settings file '{}': {}",
            settings_path, e
        );
        std::process::exit(1);
    });

    check_subscription_permissions(
        &settings_file,
        settings_path,
        settings.get_subscription().as_ref(),
    );
    drop(settings_file);

    if settings.get_clients().is_empty() && settings.get_listen_address().ip().is_loopback() {
        warn!(
            "No credentials configured (credentials_file is missing). \
            Anyone can connect to this endpoint. This is acceptable for local development \
            but should not be used in production."
        );
    }

    let tls_hosts_settings_path = args
        .get_one::<String>(TLS_HOSTS_SETTINGS_PARAM_NAME)
        .unwrap();
    let tls_hosts_settings = read_tls_hosts_settings(Path::new(tls_hosts_settings_path))
        .unwrap_or_else(|e| {
            eprintln!("Error: {e}");
            std::process::exit(1);
        });

    if args.contains_id(CLIENT_CONFIG_PARAM_NAME) {
        // The export path must not start the endpoint, so it validates the
        // settings here instead of relying on Core::new.
        if let Err(e) = Core::check_settings(&settings, &tls_hosts_settings) {
            eprintln!("Error: {e:?}");
            std::process::exit(1);
        }

        let username = args.get_one::<String>(CLIENT_CONFIG_PARAM_NAME).unwrap();
        let listen_port = settings.get_listen_address().port();
        let explicit_addresses: Vec<String> = args
            .get_many::<String>(ADDRESS_PARAM_NAME)
            .map(|vals| vals.cloned().collect())
            .unwrap_or_default();
        let addresses = select_client_addresses(
            &explicit_addresses,
            settings.get_subscription().as_ref(),
            listen_port,
        )
        .unwrap_or_else(|e| {
            eprintln!("Error: {e}");
            std::process::exit(1);
        });

        for addr in &addresses {
            if let Some(domain) = extract_domain_for_warning(addr) {
                if !domain_matches_tls_hosts(domain, &tls_hosts_settings) {
                    warn!(
                        "Domain '{}' does not match any hostname in TLS hosts settings. \
                         Please verify this is correct (it may be a typo).",
                        domain
                    );
                }
            }
        }

        let custom_sni = args.get_one::<String>(CUSTOM_SNI_PARAM_NAME).cloned();
        if let Some(ref sni) = custom_sni {
            let is_valid = tls_hosts_settings
                .get_main_hosts()
                .iter()
                .any(|host| host.hostname == *sni || host.allowed_sni.contains(sni));
            if !is_valid {
                eprintln!(
                    "Error: custom SNI '{}' does not match any hostname or allowed_sni in hosts.toml",
                    sni
                );
                std::process::exit(1);
            }
        }

        let generated_client_random_prefix = if generate_prefix {
            let generated =
                if let Some(mask_hex) = args.get_one::<String>(PREFIX_MASK_PARAM_NAME) {
                    let mask = hex::decode(mask_hex).unwrap_or_else(|_| {
                        eprintln!("Error: prefix_mask '{}' is not valid hex", mask_hex);
                        std::process::exit(1);
                    });

                    client_random_prefix::generate_with_mask(mask)
                } else {
                    client_random_prefix::generate(GeneratorParams {
                        length: *args.get_one::<usize>(PREFIX_LENGTH_PARAM_NAME).unwrap(),
                        percent: *args.get_one::<u8>(PREFIX_PERCENT_PARAM_NAME).unwrap(),
                    })
                }
                .unwrap_or_else(|err| {
                    eprintln!("Error: {}", err);
                    std::process::exit(1);
                });

            Some(generated.to_masked_hex_string())
        } else {
            None
        };

        let is_generated = generated_client_random_prefix.is_some();
        let client_random_prefix = generated_client_random_prefix.clone().or_else(|| {
            args.get_one::<String>(CLIENT_RANDOM_PREFIX_PARAM_NAME)
                .cloned()
        });

        // Validate explicit --client-random-prefix (skip for generated prefix)
        if !is_generated {
            if let Some(ref prefix) = client_random_prefix {
                let has_slash = prefix.contains('/');
                let (input_prefix, input_mask) = prefix.split_once('/').unwrap_or((prefix, ""));

                // Validate hex format
                if hex::decode(input_prefix).is_err() {
                    eprintln!("Error: client_random_prefix '{}' is not valid hex", prefix);
                    std::process::exit(1);
                }

                if (has_slash && input_mask.is_empty())
                    || (!input_mask.is_empty() && hex::decode(input_mask).is_err())
                {
                    eprintln!(
                        "Error: client_random_prefix mask '{}' is not valid hex",
                        input_mask
                    );
                    std::process::exit(1);
                }

                // Validate against rules.toml
                if let Some(rules_engine) = settings.get_rules_engine() {
                    let input_mask: Option<&str> = if input_mask.is_empty() {
                        None
                    } else {
                        Some(input_mask)
                    };

                    let matching_rule = rules_engine.config().rule.iter().find(|rule| {
                        rule.client_random_prefix
                            .as_ref()
                            .map(|p| {
                                let (rule_prefix, rule_mask): (&str, Option<&str>) = p
                                    .split_once('/')
                                    .map(|(a, b)| (a, Some(b)))
                                    .unwrap_or((p.as_str(), None));

                                // Prefix parts must be equal
                                if rule_prefix != input_prefix {
                                    return false;
                                }

                                // Mask compatibility: input mask must be same or stronger than rule mask.
                                // "Stronger" means more bits set, i.e. (input_mask & rule_mask) == rule_mask.
                                match (input_mask, rule_mask) {
                                    // Rule has no mask, any input mask is at least as strong
                                    (_, None) => true,
                                    // Input has no mask, strongest possible
                                    (None, Some(_)) => true,
                                    // Both have masks, input mask must cover all bits of rule mask
                                    (Some(mi_str), Some(mr_str)) => {
                                        match (hex::decode(mi_str), hex::decode(mr_str)) {
                                            (Ok(mi), Ok(mr)) => {
                                                mi.len() >= mr.len()
                                                    && (0..mr.len()).all(|i| mi[i] & mr[i] == mr[i])
                                            }
                                            _ => false,
                                        }
                                    }
                                }
                            })
                            .unwrap_or(false)
                    });

                    match matching_rule {
                        None => {
                            eprintln!(
                                "Error: No rule found in rules.toml matching client_random_prefix '{}'. Add the rule first or omit --client-random-prefix.",
                                prefix
                            );
                            std::process::exit(1);
                        }
                        Some(rule) if rule.action == trusttunnel::rules::RuleAction::Deny => {
                            eprintln!(
                                "Error: Matched rule in rules.toml for client_random_prefix '{}' has action 'deny'.",
                                prefix
                            );
                            std::process::exit(1);
                        }
                        Some(_) => {}
                    }
                }
            }
        }

        let name = args.get_one::<String>(NAME_PARAM_NAME).cloned();
        let dns_upstreams: Vec<String> = args
            .get_many::<String>(DNS_UPSTREAM_PARAM_NAME)
            .map(|vals| vals.cloned().collect())
            .unwrap_or_default();

        let subscription_url = settings.get_subscription().as_ref().and_then(|sub| {
            if !sub.enabled {
                return None;
            }
            let user = settings
                .get_clients()
                .iter()
                .find(|c| c.username == *username)?;
            let base: String = match args.get_one::<String>(SUBSCRIPTION_URL_PARAM_NAME) {
                Some(override_url) => {
                    if let Err(e) = client_config::validate_subscription_url_override(override_url)
                    {
                        eprintln!("{e}");
                        std::process::exit(1);
                    }
                    override_url.clone()
                }
                None => {
                    let host = client_config::subscription_url_host(
                        &tls_hosts_settings,
                        sub.hostname.as_deref(),
                    )?;
                    if let Err(e) =
                        client_config::validate_subscription_url_host(&tls_hosts_settings)
                    {
                        eprintln!("Error: {e}");
                        std::process::exit(1);
                    }
                    let port = client_config::subscription_url_port(sub.address.as_deref())
                        .map(|port| format!(":{port}"))
                        .unwrap_or_default();
                    format!("https://{}{port}{}", host.hostname, sub.path.as_str())
                }
            };
            Some(client_config::build_subscription_url(
                &base,
                &user.username,
                &user.password,
            ))
        });

        let subscription_enabled = subscription_url.is_some();

        let subscription_only = args.get_flag(SUBSCRIPTION_ONLY_PARAM_NAME);
        if !explicit_addresses.is_empty() && subscription_enabled && !subscription_only {
            eprintln!(
                "Warning: [subscription] is enabled: the exported addresses will be \
                 rewritten on the first subscription fetch, so --address can be omitted."
            );
        }

        let client_random_auth_key = args
            .get_one::<String>(CLIENT_RANDOM_AUTH_KEY_PARAM_NAME)
            .cloned();

        if let Some(ref auth_key) = client_random_auth_key {
            if !trusttunnel::rules::is_valid_hex(auth_key) {
                // The auth key is a secret, do not log its value
                eprintln!("Error: client_random_auth_key is not valid hex");
                std::process::exit(1);
            }
            // Validate against rules.toml
            if let Some(rules_engine) = settings.get_rules_engine() {
                let matching_rule = rules_engine.config().rule.iter().find(|r| {
                    r.client_random_auth_key
                        .as_ref()
                        .map(|s| s.to_lowercase())
                        .as_deref()
                        == Some(auth_key.to_lowercase().as_str())
                });
                match matching_rule {
                    None => {
                        // The auth key is a secret, do not log its value
                        eprintln!(
                            "Error: No rule found in rules.toml with matching client_random_auth_key. \
                             Add the rule first or omit --client-random-auth-key."
                        );
                        std::process::exit(1);
                    }
                    Some(rule) if rule.action == trusttunnel::rules::RuleAction::Deny => {
                        eprintln!("Error: Matched rule in rules.toml for client_random_auth_key has action 'deny'.");
                        std::process::exit(1);
                    }
                    Some(_) => {}
                }
            }
        }

        let tls_profile = args.get_one::<String>(TLS_PROFILE_PARAM_NAME).cloned();

        if let Some(ref profile) = tls_profile {
            if let Err(e) = client_config::validate_tls_profile(profile) {
                eprintln!("Error: unknown tls_profile '{}': {}", profile, e);
                std::process::exit(1);
            }
        }

        let client_config = client_config::build(
            username,
            addresses,
            settings.get_clients(),
            &tls_hosts_settings,
            custom_sni,
            client_random_prefix,
            client_random_auth_key,
            tls_profile,
            name,
            dns_upstreams,
            subscription_url,
        );

        let format = args
            .get_one::<String>(FORMAT_PARAM_NAME)
            .map(String::as_str)
            .unwrap_or("deeplink");

        if subscription_only && format != "deeplink" {
            eprintln!("Error: --subscription-only is only valid with --format deeplink.");
            std::process::exit(1);
        }
        if subscription_only && !subscription_enabled {
            eprintln!(
                "Error: --subscription-only requires [subscription] to be enabled in vpn.toml."
            );
            std::process::exit(1);
        }
        if subscription_only
            && args
                .get_one::<String>(SUBSCRIPTION_URL_PARAM_NAME)
                .is_none()
        {
            let host = settings.get_subscription().as_ref().and_then(|sub| {
                client_config::subscription_url_host(&tls_hosts_settings, sub.hostname.as_deref())
            });
            if let Some(host) = host {
                let system_verifiable = trusttunnel::cert_verification::is_system_verifiable(
                    &host.cert_chain_path,
                    &host.hostname,
                );
                if !system_verifiable {
                    eprintln!(
                        "Error: --subscription-only requires the certificate of the subscription \
                         host '{}' to be verifiable by system CAs. Export without \
                         --subscription-only so the certificate is embedded in the deep link.",
                        host.hostname
                    );
                    std::process::exit(1);
                }
            }
        }

        let output = match format {
            "toml" => client_config.compose_toml(),
            "deeplink" => {
                let deeplink = if subscription_only {
                    client_config.compose_deeplink_subscription_only()
                } else {
                    client_config.compose_deeplink()
                };
                match deeplink {
                    Ok(deep_link) => format!(
                        "{deep_link}\n\nTo connect on mobile, you can scan QR code on the page: {TRUSTTUNNEL_QR_URL}#tt={}",
                        deep_link.strip_prefix("tt://?").unwrap()
                    ),
                    Err(e) => {
                        eprintln!("Error generating deep-link: {}", e);
                        std::process::exit(1);
                    }
                }
            }
            _ => {
                eprintln!(
                    "Error: unsupported format '{}'. Use 'toml' or 'deeplink'.",
                    format
                );
                std::process::exit(1);
            }
        };

        if let Some(prefix) = generated_client_random_prefix {
            let rules_file = rules_file.unwrap_or_else(|| {
                eprintln!(
                    "Error: rules_file must be configured in settings to generate client_random_prefix"
                );
                std::process::exit(1);
            });
            append_allow_rule(&rules_file, &prefix).unwrap_or_else(|err| {
                eprintln!(
                    "Error: failed to append generated client_random_prefix to '{}': {}",
                    rules_file.path.display(),
                    err
                );
                std::process::exit(1);
            });
            eprintln!(
                "Added allow rule to '{}': {}",
                rules_file.path.display(),
                prefix
            );
        }

        println!("{output}");
        return;
    }

    let rt = {
        let mut builder = tokio::runtime::Builder::new_multi_thread();
        builder.enable_io();
        builder.enable_time();

        if let Some(n) = args.get_one::<usize>(THREADS_NUM_PARAM_NAME) {
            builder.worker_threads(*n);
        }

        builder.build().expect("Failed to set up runtime")
    };

    let shutdown = Shutdown::new();
    let authenticator: Option<Arc<dyn Authenticator>> = if !settings.get_clients().is_empty() {
        Some(Arc::new(RegistryBasedAuthenticator::new(
            settings.get_clients(),
        )))
    } else {
        None
    };
    let core = match Core::new(
        settings,
        authenticator,
        tls_hosts_settings,
        shutdown.clone(),
    ) {
        Ok(core) => Arc::new(core),
        Err(e) => {
            eprintln!("Error: {e:?}");
            std::process::exit(1);
        }
    };

    let listen_task = {
        let core = core.clone();
        async move { core.listen().await }
    };

    let reload_tls_hosts_and_subscription_task = {
        let tls_hosts_settings_path = tls_hosts_settings_path.clone();
        let settings_path = settings_path.clone();
        async move {
            let mut sighup_listener = signal::unix::signal(signal::unix::SignalKind::hangup())
                .expect("Couldn't start SIGHUP listener");

            loop {
                sighup_listener.recv().await;
                info!("Reloading TLS hosts settings");

                let tls_hosts_settings =
                    match read_tls_hosts_settings(Path::new(&tls_hosts_settings_path)) {
                        Ok(s) => s,
                        Err(e) => {
                            error!(
                                "Failed to reload TLS hosts settings: {}; keeping previous",
                                e
                            );
                            continue;
                        }
                    };

                info!("Reloading subscription settings");
                let subscription =
                    read_settings_file(&settings_path).and_then(|(contents, file)| {
                        let sub = extract_subscription(&contents).map_err(|e| {
                            std::io::Error::other(format!(
                                "Couldn't parse the subscription section: {}",
                                e
                            ))
                        })?;
                        check_subscription_permissions(&file, &settings_path, sub.as_ref());
                        Ok(sub)
                    });
                match subscription {
                    Ok(sub) => {
                        if let Err(e) =
                            core.reload_tls_hosts_and_subscription_settings(sub, tls_hosts_settings)
                        {
                            error!(
                                "Failed to reload TLS hosts and subscription settings: {}; keeping previous",
                                e
                            );
                        } else {
                            info!("TLS hosts and subscription settings are successfully reloaded");
                        }
                    }
                    Err(e) => error!(
                        "Failed to reload subscription settings: {}; keeping previous",
                        e
                    ),
                }
            }
        }
    };

    #[allow(clippy::await_holding_lock)]
    let interrupt_task = async move {
        tokio::signal::ctrl_c().await.unwrap();
        shutdown.lock().unwrap().submit();
        shutdown.lock().unwrap().completion().await
    };

    let exit_code = rt.block_on(async move {
        tokio::select! {
            listen_result = listen_task => match listen_result {
                Ok(()) => 0,
                Err(e) => {
                    error!("Error while listening IO events: {}", e);
                    1
                }
            },
            _ = reload_tls_hosts_and_subscription_task => {
                error!("Error while reloading TLS hosts and subscription");
                1
            },
            _ = interrupt_task => {
                info!("Interrupted by user");
                0
            },
        }
    });

    std::process::exit(exit_code);
}

/// Returns the domain part of an address string if it is a domain (not an IP).
/// Returns `None` for IP addresses (both IPv4 and IPv6).
fn extract_domain_for_warning(addr: &str) -> Option<&str> {
    if SocketAddr::from_str(addr).is_ok() {
        return None;
    }
    if addr.parse::<std::net::IpAddr>().is_ok() {
        return None;
    }
    let domain = addr.rsplit_once(':').map(|(d, _)| d).unwrap_or(addr);
    if domain.parse::<std::net::IpAddr>().is_ok() {
        return None;
    }
    Some(domain)
}

fn domain_matches_tls_hosts(domain: &str, tls_hosts_settings: &settings::TlsHostsSettings) -> bool {
    tls_hosts_settings
        .get_main_hosts()
        .iter()
        .any(|h| h.hostname == domain || h.allowed_sni.iter().any(|s| s == domain))
}

struct RulesFile {
    path: PathBuf,
    create: bool,
}

fn append_allow_rule(rules_file: &RulesFile, client_random_prefix: &str) -> std::io::Result<()> {
    let mut existing = if rules_file.create {
        None
    } else {
        Some(utils::open_locked_file(&rules_file.path, true)?)
    };
    let mut content = String::new();
    if let Some(file) = &mut existing {
        file.read_to_string(&mut content)?;
    }
    let mut doc: Document = content
        .parse()
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    let config = trusttunnel::rules::RulesConfig::from_toml_document(doc.clone())
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e.message()))?;
    config
        .validate()
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;

    let mut new_rule = Table::new();
    new_rule.insert(
        "client_random_prefix",
        toml_edit::value(client_random_prefix),
    );
    new_rule.insert("action", toml_edit::value("allow"));

    let tables = doc
        .entry("rule")
        .or_insert(Item::ArrayOfTables(Default::default()))
        .as_array_of_tables_mut()
        .ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "rules must be specified as [[rule]] tables",
            )
        })?;
    let mut updated = toml_edit::ArrayOfTables::new();
    updated.push(new_rule);
    updated.extend(tables.iter().cloned());
    *tables = updated;

    let updated = doc.to_string();
    if let Some(mut file) = existing {
        file.rewind()?;
        file.write_all(updated.as_bytes())?;
        file.set_len(updated.len() as u64)?;
    } else {
        let dir = rules_file
            .path
            .parent()
            .filter(|dir| !dir.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        let mut staged = tempfile::NamedTempFile::new_in(dir)?;
        staged.write_all(updated.as_bytes())?;
        staged.as_file().sync_all()?;
        staged.persist_noclobber(&rules_file.path)?;
    }
    Ok(())
}

fn read_settings_file(path: &str) -> std::io::Result<(String, std::fs::File)> {
    let file = std::fs::File::open(path)?;
    Ok((std::io::read_to_string(&file)?, file))
}

fn check_subscription_permissions(
    file: &std::fs::File,
    path: &str,
    subscription: Option<&trusttunnel::subscription::SubscriptionSettings>,
) {
    if subscription
        .and_then(|sub| sub.client_random_auth_key.as_deref())
        .is_some_and(|key| !key.is_empty())
    {
        utils::warn_if_insecure_permissions(file, path);
    }
}

fn parse_settings(
    contents: &str,
    settings_path: &Path,
    generate_prefix: bool,
) -> Result<(Settings, Option<RulesFile>), toml_edit::de::Error> {
    let mut doc: Document = contents.parse()?;
    let rules_file = doc
        .get("rules_file")
        .and_then(Item::as_str)
        .filter(|path| !path.is_empty())
        .map(|path| {
            let path = settings_path.parent().unwrap_or(Path::new(".")).join(path);
            let create = generate_prefix && matches!(path.try_exists(), Ok(false));
            RulesFile { path, create }
        });
    if let Some(file) = &rules_file {
        if file.create {
            doc.remove("rules_file");
            let settings: Settings = toml_edit::de::from_str(&doc.to_string())?;
            return Ok((
                settings.with_rules_engine(RulesEngine::default_allow()),
                rules_file,
            ));
        }
        doc["rules_file"] = toml_edit::value(file.path.to_string_lossy().into_owned());
    }
    Ok((toml_edit::de::from_str(&doc.to_string())?, rules_file))
}

/// Select the `addresses` list for the exported client config: explicit
/// `--address` values, or the `[subscription] address` as fallback.
fn select_client_addresses(
    explicit: &[String],
    subscription: Option<&trusttunnel::subscription::SubscriptionSettings>,
    listen_port: u16,
) -> std::io::Result<Vec<String>> {
    if !explicit.is_empty() {
        return Ok(explicit
            .iter()
            .map(|a| parse_endpoint_address(a, listen_port))
            .collect());
    }
    let address = subscription
        .filter(|sub| sub.enabled)
        .and_then(|sub| sub.address.as_deref())
        .ok_or_else(|| {
            std::io::Error::other(
                "no --address specified and [subscription] is not usable as a fallback \
                 (requires enabled = true and hostname and address set in vpn.toml)",
            )
        })?;
    Ok(vec![parse_endpoint_address(address, listen_port)])
}

/// Parse an endpoint address string into a normalized `host:port` format.
///
/// Accepts the following formats:
/// - `IP:port` (e.g. `1.2.3.4:443`, `[::1]:443`)
/// - `IP` without port (e.g. `1.2.3.4`, `::1`) — `default_port` is appended
/// - `domain:port` (e.g. `vpn.example.com:443`)
/// - `domain` without port (e.g. `vpn.example.com`) — `default_port` is appended
fn parse_endpoint_address(input: &str, default_port: u16) -> String {
    if let Ok(addr) = SocketAddr::from_str(input) {
        return addr.to_string();
    }
    if let Ok(addr) = SocketAddr::from_str(&format!("{input}:{default_port}")) {
        return addr.to_string();
    }
    if let Ok(ip) = input.parse::<std::net::IpAddr>() {
        return SocketAddr::new(ip, default_port).to_string();
    }
    if let Some((domain, port_str)) = input.rsplit_once(':') {
        let port: u16 = port_str.parse().unwrap_or_else(|_| {
            panic!(
                "Failed to parse port in address '{}'. \
                 Expected `ip`, `ip:port`, `domain`, or `domain:port` format.",
                input
            );
        });
        format!("{domain}:{port}")
    } else {
        format!("{input}:{default_port}")
    }
}

/// Reads and parses the TLS hosts settings file.
fn read_tls_hosts_settings(path: &Path) -> std::io::Result<settings::TlsHostsSettings> {
    let contents = std::fs::read_to_string(path).map_err(|e| {
        std::io::Error::other(format!("Couldn't read the TLS hosts settings file: {e}"))
    })?;
    toml::from_str(&contents).map_err(|e| {
        std::io::Error::other(format!("Couldn't parse the TLS hosts settings file: {e}"))
    })
}

#[derive(serde::Deserialize)]
struct SubscriptionOnly {
    #[serde(default)]
    subscription: Option<trusttunnel::subscription::SubscriptionSettings>,
}

/// Extract just the `[subscription]` section from `vpn.toml` contents.
///
/// Re-parsing the whole `Settings` would re-read `credentials.toml` and
/// re-validate unrelated fields; this wrapper ignores all other keys (serde
/// ignores unknown fields by default) and only validates `[subscription]` via
/// `Core::reload_tls_hosts_and_subscription_settings`.
fn extract_subscription(
    contents: &str,
) -> Result<Option<trusttunnel::subscription::SubscriptionSettings>, toml::de::Error> {
    let only: SubscriptionOnly = toml::from_str(contents)?;
    Ok(only.subscription)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_tls_hosts(hostnames: &[&str]) -> settings::TlsHostsSettings {
        use std::sync::atomic::{AtomicU64, Ordering};
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let id = COUNTER.fetch_add(1, Ordering::Relaxed);
        let tmp = std::env::temp_dir().join(format!("trusttunnel_test_cert_{id}.pem"));
        std::fs::write(&tmp, b"").unwrap();
        let path = tmp.to_str().unwrap();
        let entries: String = hostnames
            .iter()
            .map(|&h| {
                format!(
                    "[[main_hosts]]\nhostname = \"{}\"\ncert_chain_path = \"{}\"\nprivate_key_path = \"{}\"\n",
                    h, path, path
                )
            })
            .collect();
        toml::from_str(&entries).unwrap()
    }

    #[test]
    fn test_extract_domain_ipv4_returns_none() {
        assert_eq!(extract_domain_for_warning("1.2.3.4:443"), None);
    }

    #[test]
    fn test_extract_domain_ipv6_returns_none() {
        assert_eq!(extract_domain_for_warning("[::1]:443"), None);
    }

    #[test]
    fn test_extract_domain_bare_ipv6_returns_none() {
        assert_eq!(extract_domain_for_warning("::1"), None);
    }

    #[test]
    fn test_extract_domain_with_port_returns_domain() {
        assert_eq!(
            extract_domain_for_warning("vpn.example.com:443"),
            Some("vpn.example.com")
        );
    }

    #[test]
    fn test_extract_domain_without_port_returns_domain() {
        assert_eq!(
            extract_domain_for_warning("vpn.example.com"),
            Some("vpn.example.com")
        );
    }

    #[test]
    fn test_domain_matches_tls_hosts_exact() {
        let hosts = make_tls_hosts(&["vpn.example.com"]);
        assert!(domain_matches_tls_hosts("vpn.example.com", &hosts));
    }

    #[test]
    fn test_domain_matches_tls_hosts_no_match() {
        let hosts = make_tls_hosts(&["vpn.example.com"]);
        assert!(!domain_matches_tls_hosts("other.example.com", &hosts));
    }

    #[test]
    fn test_domain_matches_tls_hosts_allowed_sni() {
        use std::sync::atomic::{AtomicU64, Ordering};
        static COUNTER: AtomicU64 = AtomicU64::new(1000);
        let id = COUNTER.fetch_add(1, Ordering::Relaxed);
        let tmp = std::env::temp_dir().join(format!("trusttunnel_test_cert_{id}.pem"));
        std::fs::write(&tmp, b"").unwrap();
        let path = tmp.to_str().unwrap();
        let toml = format!(
            "[[main_hosts]]\nhostname = \"vpn.example.com\"\ncert_chain_path = \"{}\"\nprivate_key_path = \"{}\"\nallowed_sni = [\"alias.example.com\"]\n",
            path, path
        );
        let hosts: settings::TlsHostsSettings = toml::from_str(&toml).unwrap();
        assert!(domain_matches_tls_hosts("alias.example.com", &hosts));
    }

    #[test]
    fn test_domain_matches_tls_hosts_different_host() {
        let hosts = make_tls_hosts(&["other.example.com"]);
        assert!(!domain_matches_tls_hosts("vpn.example.com", &hosts));
    }

    #[test]
    fn test_parse_ipv4_with_port() {
        assert_eq!(parse_endpoint_address("1.2.3.4:443", 8443), "1.2.3.4:443");
    }

    #[test]
    fn test_parse_ipv4_without_port() {
        assert_eq!(parse_endpoint_address("1.2.3.4", 443), "1.2.3.4:443");
    }

    #[test]
    fn test_parse_ipv6_with_port() {
        assert_eq!(parse_endpoint_address("[::1]:443", 8443), "[::1]:443");
    }

    #[test]
    fn test_parse_ipv6_without_port() {
        assert_eq!(parse_endpoint_address("::1", 443), "[::1]:443");
    }

    #[test]
    fn test_parse_domain_with_port() {
        assert_eq!(
            parse_endpoint_address("vpn.example.com:8443", 443),
            "vpn.example.com:8443"
        );
    }

    #[test]
    fn test_parse_domain_without_port() {
        assert_eq!(
            parse_endpoint_address("vpn.example.com", 443),
            "vpn.example.com:443"
        );
    }

    #[test]
    fn test_parse_domain_default_port_applied() {
        assert_eq!(
            parse_endpoint_address("my-vpn.example.org", 8443),
            "my-vpn.example.org:8443"
        );
    }

    #[test]
    #[should_panic(expected = "Failed to parse port")]
    fn test_parse_domain_invalid_port() {
        parse_endpoint_address("vpn.example.com:notaport", 443);
    }

    #[test]
    fn test_parse_ipv6_with_port_bracket_notation() {
        assert_eq!(
            parse_endpoint_address("[2001:db8::1]:443", 8443),
            "[2001:db8::1]:443"
        );
    }

    #[test]
    fn test_parse_bare_ipv6_without_port_gets_default() {
        assert_eq!(
            parse_endpoint_address("2001:db8::1", 443),
            "[2001:db8::1]:443"
        );
    }

    const SETTINGS_WITH_RULES: &str =
        "listen_address = \"127.0.0.1:443\"\nrules_file = \"rules.toml\"\n[listen_protocols]\n";

    #[test]
    fn parse_settings_loads_rules_from_settings_dir() {
        let dir = tempfile::tempdir().unwrap();
        let rules_path = dir.path().join("rules.toml");
        std::fs::write(&rules_path, "[[rule]]\naction = \"deny\"\n").unwrap();

        let (settings, file) =
            parse_settings(SETTINGS_WITH_RULES, &dir.path().join("vpn.toml"), false).unwrap();

        assert_eq!(file.unwrap().path, rules_path);
        assert_eq!(
            settings.get_rules_engine().as_ref().unwrap().config().rule[0].action,
            trusttunnel::rules::RuleAction::Deny
        );
    }

    #[test]
    fn parse_settings_only_allows_missing_file_for_prefix_generation() {
        let dir = tempfile::tempdir().unwrap();
        let settings_path = dir.path().join("vpn.toml");
        let rules_path = dir.path().join("rules.toml");

        assert!(parse_settings(SETTINGS_WITH_RULES, &settings_path, false).is_err());
        let (settings, file) = parse_settings(SETTINGS_WITH_RULES, &settings_path, true).unwrap();
        assert!(file.unwrap().create);
        assert!(settings
            .get_rules_engine()
            .as_ref()
            .unwrap()
            .config()
            .rule
            .is_empty());
        assert!(!rules_path.exists());
    }

    #[test]
    fn parse_settings_rejects_bad_rules_even_during_prefix_generation() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("rules.toml"),
            "[[rule]]\naction = \"dnye\"\n",
        )
        .unwrap();
        assert!(parse_settings(SETTINGS_WITH_RULES, &dir.path().join("vpn.toml"), true).is_err());
    }

    #[test]
    fn append_allow_rule_creates_new_rule_without_replacing_an_existing_file() {
        let dir = tempfile::tempdir().unwrap();
        let file = RulesFile {
            path: dir.path().join("rules.toml"),
            create: true,
        };
        append_allow_rule(&file, "abcd/fff0").unwrap();

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                file.path.metadata().unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
        let expected = "[[rule]]\nclient_random_prefix = \"abcd/fff0\"\naction = \"allow\"\n";
        assert_eq!(std::fs::read_to_string(&file.path).unwrap(), expected);
        let err = append_allow_rule(&file, "beef/fff0").unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::AlreadyExists);
        assert_eq!(std::fs::read_to_string(&file.path).unwrap(), expected);
    }

    #[test]
    fn append_allow_rule_preserves_rules_and_puts_the_generated_rule_first() {
        let dir = tempfile::tempdir().unwrap();
        let file = RulesFile {
            path: dir.path().join("rules.toml"),
            create: false,
        };
        for contents in [
            "[[rule]]\naction = \"deny\"\n",
            "[[rule]]\ncidr = \"10.0.0.0/8\"\naction = \"allow\"\n",
        ] {
            std::fs::write(&file.path, contents).unwrap();

            append_allow_rule(&file, "abcd/fff0").unwrap();

            let updated = std::fs::read_to_string(&file.path).unwrap();
            let original: trusttunnel::rules::RulesConfig = toml::from_str(contents).unwrap();
            let updated: trusttunnel::rules::RulesConfig = toml::from_str(&updated).unwrap();
            assert_eq!(updated.rule.len(), 2);
            assert_eq!(
                updated.rule[0].client_random_prefix.as_deref(),
                Some("abcd/fff0")
            );
            assert_eq!(
                updated.rule[0].action,
                trusttunnel::rules::RuleAction::Allow
            );
            assert_eq!(updated.rule[1].action, original.rule[0].action);
            assert_eq!(updated.rule[1].cidr, original.rule[0].cidr);
        }
    }

    #[test]
    fn append_allow_rule_rejects_missing_or_invalid_existing_file() {
        let dir = tempfile::tempdir().unwrap();
        let file = RulesFile {
            path: dir.path().join("rules.toml"),
            create: false,
        };
        let err = append_allow_rule(&file, "abcd/fff0").unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::NotFound);
        assert!(!file.path.exists());

        for invalid in [
            "[[rule]]\naction = \"dnye\"\n",
            "rule = [{ action = \"deny\" }]\n",
            "rule = []\n",
        ] {
            std::fs::write(&file.path, invalid).unwrap();
            let err = append_allow_rule(&file, "abcd/fff0").unwrap_err();
            assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
            assert_eq!(std::fs::read_to_string(&file.path).unwrap(), invalid);
        }
    }

    #[cfg(unix)]
    #[test]
    fn append_allow_rule_updates_existing_file_in_a_read_only_directory() {
        use std::os::unix::fs::{symlink, MetadataExt, PermissionsExt};

        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("target.toml");
        let file = RulesFile {
            path: dir.path().join("rules.toml"),
            create: false,
        };
        let original = "[[rule]]\naction = \"deny\"\n";
        std::fs::write(&target, original).unwrap();
        std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o640)).unwrap();
        symlink(&target, &file.path).unwrap();
        let mut reader = std::fs::File::open(&target).unwrap();
        let metadata = reader.metadata().unwrap();

        let dir_permissions = std::fs::metadata(dir.path()).unwrap().permissions();
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o500)).unwrap();
        let result = append_allow_rule(&file, "abcd/fff0");
        std::fs::set_permissions(dir.path(), dir_permissions).unwrap();
        result.unwrap();

        let mut updated = String::new();
        reader.read_to_string(&mut updated).unwrap();
        assert!(file.path.is_symlink());
        assert_eq!(updated, std::fs::read_to_string(&file.path).unwrap());
        assert!(updated.contains("abcd/fff0"));
        assert!(updated.contains(original));
        let updated_metadata = std::fs::metadata(&target).unwrap();
        assert_eq!(updated_metadata.ino(), metadata.ino());
        assert_eq!(
            updated_metadata.permissions().mode(),
            metadata.permissions().mode()
        );
        assert_eq!(updated_metadata.uid(), metadata.uid());
        assert_eq!(updated_metadata.gid(), metadata.gid());
    }

    #[test]
    fn append_allow_rule_preserves_concurrent_updates() {
        let dir = tempfile::tempdir().unwrap();
        let file = RulesFile {
            path: dir.path().join("rules.toml"),
            create: false,
        };
        std::fs::write(&file.path, "[[rule]]\naction = \"deny\"\n").unwrap();
        let barrier = std::sync::Barrier::new(2);
        std::thread::scope(|scope| {
            for prefix in ["abcd/fff0", "beef/fff0"] {
                let file = &file;
                let barrier = &barrier;
                scope.spawn(move || {
                    barrier.wait();
                    append_allow_rule(file, prefix).unwrap();
                });
            }
        });
        let updated = std::fs::read_to_string(&file.path).unwrap();
        let config: trusttunnel::rules::RulesConfig = toml::from_str(&updated).unwrap();
        assert_eq!(config.rule.len(), 3);
        for prefix in ["abcd/fff0", "beef/fff0"] {
            assert!(config.rule[..2]
                .iter()
                .any(|rule| rule.client_random_prefix.as_deref() == Some(prefix)));
        }
        assert_eq!(config.rule[2].action, trusttunnel::rules::RuleAction::Deny);
    }

    #[test]
    fn read_tls_hosts_settings_parses_valid_file() {
        let cert = std::env::temp_dir().join("trusttunnel_read_tls_hosts_cert.pem");
        std::fs::write(&cert, b"").unwrap();
        let config = std::env::temp_dir().join("trusttunnel_read_tls_hosts_valid.toml");
        std::fs::write(
            &config,
            format!(
                "[[main_hosts]]\nhostname = \"vpn.example.com\"\ncert_chain_path = \"{}\"\nprivate_key_path = \"{}\"\n",
                cert.display(),
                cert.display()
            ),
        )
        .unwrap();

        let hosts = read_tls_hosts_settings(&config).unwrap();

        assert_eq!(hosts.get_main_hosts().len(), 1);
        assert_eq!(hosts.get_main_hosts()[0].hostname, "vpn.example.com");
    }

    #[test]
    fn read_tls_hosts_settings_missing_file_is_read_error() {
        let path = std::env::temp_dir().join("trusttunnel_read_tls_hosts_missing.toml");
        let _ = std::fs::remove_file(&path);

        let err = read_tls_hosts_settings(&path)
            .err()
            .expect("expected error");

        assert!(err
            .to_string()
            .contains("Couldn't read the TLS hosts settings file"));
    }

    #[test]
    fn read_tls_hosts_settings_invalid_toml_is_parse_error() {
        let path = std::env::temp_dir().join("trusttunnel_read_tls_hosts_invalid.toml");
        std::fs::write(&path, "not [ valid toml").unwrap();

        let err = read_tls_hosts_settings(&path)
            .err()
            .expect("expected error");

        assert!(err
            .to_string()
            .contains("Couldn't parse the TLS hosts settings file"));
    }

    #[test]
    fn extract_subscription_parses_enabled_section() {
        let toml = "[subscription]\nenabled = true\nhostname = \"vpn.example.com\"\naddress = \"1.2.3.4:443\"\n";
        let sub = extract_subscription(toml).unwrap().unwrap();
        assert!(sub.enabled);
        assert_eq!(sub.hostname.as_deref(), Some("vpn.example.com"));
        assert_eq!(sub.path, "/subscription");
    }

    #[test]
    fn extract_subscription_returns_none_when_absent() {
        let toml = "listen_address = \"0.0.0.0:443\"\n";
        assert!(extract_subscription(toml).unwrap().is_none());
    }

    #[test]
    fn extract_subscription_ignores_other_keys() {
        let toml = "listen_address = \"0.0.0.0:443\"\n[subscription]\nenabled = true\n";
        let sub = extract_subscription(toml).unwrap().unwrap();
        assert!(sub.enabled);
    }

    fn sub_settings(
        enabled: bool,
        hostname: Option<&str>,
        address: Option<&str>,
    ) -> trusttunnel::subscription::SubscriptionSettings {
        trusttunnel::subscription::SubscriptionSettings {
            enabled,
            hostname: hostname.map(str::to_string),
            address: address.map(str::to_string),
            ..Default::default()
        }
    }

    #[test]
    fn select_addresses_explicit_wins() {
        let explicit = vec!["1.2.3.4:443".to_string(), "10.0.0.1:8443".to_string()];
        let sub = sub_settings(true, Some("vpn.example.com"), Some("5.6.7.8:443"));
        let result = select_client_addresses(&explicit, Some(&sub), 443).unwrap();
        assert_eq!(result, explicit);
    }

    #[test]
    fn select_addresses_falls_back_to_subscription() {
        let sub = sub_settings(true, Some("vpn.example.com"), Some("5.6.7.8:8000"));
        let result = select_client_addresses(&[], Some(&sub), 443).unwrap();
        assert_eq!(result, vec!["5.6.7.8:8000".to_string()]);
    }

    #[test]
    fn select_addresses_subscription_fallback_gets_listen_port_when_missing() {
        let sub = sub_settings(true, Some("vpn.example.com"), Some("5.6.7.8"));
        let result = select_client_addresses(&[], Some(&sub), 8443).unwrap();
        assert_eq!(result, vec!["5.6.7.8:8443".to_string()]);
    }

    #[test]
    fn select_addresses_errors_without_address_and_subscription() {
        assert!(select_client_addresses(&[], None, 443).is_err());
    }

    #[test]
    fn select_addresses_errors_when_subscription_disabled() {
        let sub = sub_settings(false, Some("vpn.example.com"), Some("5.6.7.8:443"));
        assert!(select_client_addresses(&[], Some(&sub), 443).is_err());
    }

    #[test]
    fn select_addresses_errors_when_subscription_has_no_address() {
        let sub = sub_settings(true, Some("vpn.example.com"), None);
        assert!(select_client_addresses(&[], Some(&sub), 443).is_err());
    }
}
