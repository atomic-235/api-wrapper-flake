use std::collections::HashMap;
use std::io::{IsTerminal, Read};
use std::path::PathBuf;
use std::time::Duration;

use anyhow::{anyhow, bail, Context, Result};
use base64::Engine;
use clap::{Parser, Subcommand};
use serde::Deserialize;
use serde_json::Value;
use url::Url;

/// Generic authenticated HTTP client. The profile names a sops file; the CLI
/// decrypts it, applies auth, and sends a raw request. Secrets never enter
/// argv, the environment, or the output.
#[derive(Parser)]
#[command(
    name = "api-wrapper",
    version,
    about,
    after_help = "Request: api-wrapper <profile> <METHOD> <path> [--payload JSON] [--form K=V] [--query K=V] [--header K=V] [--base URL] [--raw]\n\nSecrets are read from the sops file named by the profile (decrypted with\n`sops decrypt --output-type json`). JSON on stdin overrides the file, for tests\nor explicit `sops decrypt | api-wrapper` use.\n\n{NAME} placeholders in path, query, headers, form values and payload are\nreplaced from the decrypted secrets."
)]
struct Cli {
    /// Profiles JSON (default: $API_PROFILES, then ~/.config/api-wrapper/profiles.json)
    #[arg(long, global = true, env = "API_PROFILES", value_name = "PATH")]
    profiles: Option<PathBuf>,

    /// Print raw response bodies instead of pretty-printing JSON
    #[arg(long, global = true)]
    raw: bool,

    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// List configured profiles
    Profiles,
    /// Show one profile (secret key names only, never values)
    Show { profile: String },
    /// Raw request: api-wrapper <profile> <METHOD> <path> [options]
    #[command(external_subcommand)]
    External(Vec<String>),
}

#[derive(Deserialize)]
struct ConfigFile {
    #[serde(default)]
    secrets_root: Option<String>,
    #[serde(default)]
    profiles: HashMap<String, Profile>,
}

struct Config {
    secrets_root: Option<String>,
    profiles: HashMap<String, Profile>,
}

#[derive(Deserialize, Clone)]
struct Profile {
    base_url: String,
    /// Sops file, relative to `secrets_root`. No file means no sops call.
    #[serde(default)]
    secrets: Option<String>,
    /// Non-secret values usable in placeholders (e.g. an account id in a path).
    #[serde(default)]
    vars: HashMap<String, String>,
    #[serde(default)]
    auth: Auth,
    #[serde(default)]
    headers: HashMap<String, String>,
}

#[derive(Deserialize, Clone, Default)]
#[serde(tag = "type", rename_all = "lowercase")]
enum Auth {
    #[default]
    None,
    Basic {
        username: String,
        password: String,
    },
    Bearer {
        token: String,
    },
    Header {
        name: String,
        value: String,
    },
    Query {
        name: String,
        value: String,
    },
}

#[derive(Default)]
struct Options {
    payload: Option<String>,
    form: Vec<(String, String)>,
    query: Vec<(String, String)>,
    headers: Vec<(String, String)>,
    base: Option<String>,
    raw: bool,
}

enum AuthValue {
    None,
    Basic(String, String),
    Bearer(String),
    Header(String, String),
    Query(String, String),
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    let path = profiles_path(cli.profiles)?;
    let config = load_config(&path)?;

    match cli.command {
        Command::Profiles => {
            let mut names: Vec<&String> = config.profiles.keys().collect();
            names.sort();
            for name in names {
                let profile = &config.profiles[name];
                println!(
                    "{name:<12} {}  {}",
                    profile.base_url,
                    auth_summary(&profile.auth)
                );
            }
        }
        Command::Show { profile } => {
            let entry = config
                .profiles
                .get(&profile)
                .ok_or_else(|| unknown_profile(&profile, &config.profiles))?;
            println!("profile   {profile}");
            println!("base_url  {}", entry.base_url);
            println!("secrets   {}", entry.secrets.as_deref().unwrap_or("-"));
            if !entry.vars.is_empty() {
                let mut vars: Vec<&String> = entry.vars.keys().collect();
                vars.sort();
                println!(
                    "vars      {}",
                    vars.iter()
                        .map(|var| var.as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                );
            }
            println!("auth      {}", auth_summary(&entry.auth));
            if !entry.headers.is_empty() {
                let mut headers: Vec<&String> = entry.headers.keys().collect();
                headers.sort();
                println!(
                    "headers   {}",
                    headers
                        .iter()
                        .map(|header| header.as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                );
            }
        }
        Command::External(args) => {
            let (profile_name, method, path, options) = parse_request(args)?;
            run_request(&profile_name, &method, &path, options, &config, cli.raw)?;
        }
    }

    Ok(())
}

fn profiles_path(explicit: Option<PathBuf>) -> Result<PathBuf> {
    if let Some(path) = explicit {
        return Ok(path);
    }
    let base = match std::env::var("XDG_CONFIG_HOME") {
        Ok(value) if !value.is_empty() => PathBuf::from(value),
        _ => PathBuf::from(
            std::env::var("HOME").context("neither API_PROFILES, XDG_CONFIG_HOME nor HOME is set")?,
        )
        .join(".config"),
    };
    Ok(base.join("api-wrapper").join("profiles.json"))
}

fn load_config(path: &PathBuf) -> Result<Config> {
    let raw = std::fs::read_to_string(path)
        .with_context(|| format!("read profiles from {}", path.display()))?;
    let value: Value = serde_json::from_str(&raw)
        .with_context(|| format!("parse profiles JSON from {}", path.display()))?;

    // Accept both {"secrets_root": ..., "profiles": {...}} and a bare profile map.
    if value.get("profiles").is_some() {
        let file: ConfigFile = serde_json::from_value(value)
            .with_context(|| format!("parse profiles in {}", path.display()))?;
        Ok(Config {
            secrets_root: file.secrets_root,
            profiles: file.profiles,
        })
    } else {
        let profiles: HashMap<String, Profile> = serde_json::from_value(value)
            .with_context(|| format!("parse profiles in {}", path.display()))?;
        Ok(Config {
            secrets_root: None,
            profiles,
        })
    }
}

fn unknown_profile(name: &str, profiles: &HashMap<String, Profile>) -> anyhow::Error {
    let mut names: Vec<&str> = profiles.keys().map(String::as_str).collect();
    names.sort();
    anyhow!("unknown profile {name}; known: {}", names.join(", "))
}

fn auth_summary(auth: &Auth) -> String {
    match auth {
        Auth::None => "none".to_string(),
        Auth::Basic { username, password } => format!("basic ({username}:{password})"),
        Auth::Bearer { token } => format!("bearer ({token})"),
        Auth::Header { name, value } => format!("header {name} ({value})"),
        Auth::Query { name, value } => format!("query {name} ({value})"),
    }
}

/// JSON on stdin wins when present (explicit `sops decrypt | api-wrapper` or
/// tests). Otherwise decrypt the sops file named by the profile.
fn load_secrets(config: &Config, profile: &Profile) -> Result<HashMap<String, String>> {
    if !std::io::stdin().is_terminal() {
        let mut raw = String::new();
        std::io::stdin()
            .read_to_string(&mut raw)
            .context("read secrets from stdin")?;
        if !raw.trim().is_empty() {
            return parse_secrets(&raw);
        }
    }

    let Some(file) = profile.secrets.as_deref() else {
        return Ok(HashMap::new());
    };
    let path = secrets_path(config, file)?;
    if !path.is_file() {
        bail!(
            "no sops file {} (profile secrets = {file:?})",
            path.display()
        );
    }

    let output = std::process::Command::new("sops")
        .args(["decrypt", "--output-type", "json"])
        .arg(&path)
        .output()
        .context("run sops; is it installed and on PATH?")?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        bail!("sops decrypt failed for {}: {}", path.display(), stderr.trim());
    }
    parse_secrets(&String::from_utf8_lossy(&output.stdout))
}

fn parse_secrets(raw: &str) -> Result<HashMap<String, String>> {
    let value: Value = serde_json::from_str(raw).context("parse secrets JSON")?;
    let Value::Object(map) = value else {
        bail!("secrets JSON must be an object");
    };

    let mut secrets = HashMap::new();
    for (key, value) in map {
        let rendered = match value {
            Value::String(text) => text,
            Value::Number(number) => number.to_string(),
            _ => bail!("secret {key} must be a string or number"),
        };
        secrets.insert(key, rendered);
    }
    Ok(secrets)
}

fn secrets_path(config: &Config, file: &str) -> Result<PathBuf> {
    if file.is_empty() {
        bail!("profile has an empty secrets filename");
    }
    if file.starts_with('/') || file.split('/').any(|part| part == "..") {
        bail!("secrets must be a relative filename without '..' (got {file})");
    }

    let root = config
        .secrets_root
        .clone()
        .or_else(|| std::env::var("SECRETS_DIR").ok().filter(|value| !value.is_empty()))
        .or_else(|| {
            std::env::var("HOME")
                .ok()
                .map(|home| format!("{home}/projects/personal/dotfiles/nix/secrets"))
        })
        .ok_or_else(|| anyhow!("no secrets_root, SECRETS_DIR or HOME"))?;

    Ok(PathBuf::from(expand_tilde(&root)?).join(file))
}

fn expand_tilde(path: &str) -> Result<String> {
    if path == "~" || path.starts_with("~/") {
        let home = std::env::var("HOME").context("HOME is not set; cannot expand ~")?;
        Ok(if path == "~" {
            home
        } else {
            format!("{home}/{}", &path[2..])
        })
    } else {
        Ok(path.to_string())
    }
}

/// Replace `{SECRET_NAME}` in a value with the matching secret. Only
/// identifier-shaped placeholders are considered, so JSON object braces and
/// other `{...}` text are left alone. Unknown placeholders are untouched.
fn substitute(value: &str, secrets: &HashMap<String, String>) -> String {
    let mut out = String::with_capacity(value.len());
    let mut index = 0;
    while index < value.len() {
        let rest = &value[index..];
        let Some(open) = rest.find('{') else {
            out.push_str(rest);
            break;
        };
        out.push_str(&rest[..open]);

        let after = &rest[open + 1..];
        let Some(close) = after.find('}') else {
            out.push_str(&rest[open..]);
            break;
        };
        let key = &after[..close];
        let identifier = !key.is_empty()
            && key
                .chars()
                .next()
                .map(|first| first.is_ascii_alphabetic() || first == '_')
                .unwrap_or(false)
            && key
                .chars()
                .all(|ch| ch.is_ascii_alphanumeric() || ch == '_');

        match secrets.get(key) {
            Some(secret) if identifier => {
                out.push_str(secret);
                index += open + 1 + close + 1;
            }
            _ => {
                out.push('{');
                index += open + 1;
            }
        }
    }
    out
}

fn parse_request(mut args: Vec<String>) -> Result<(String, String, String, Options)> {
    if args.len() < 3 {
        bail!(
            "usage: api-wrapper <profile> <METHOD> <path> \
             [--payload JSON] [--form K=V] [--query K=V] [--header K=V] [--base URL] [--raw]"
        );
    }

    let profile = args.remove(0);
    let method = args.remove(0).to_uppercase();
    let path = args.remove(0);
    if path.is_empty() {
        bail!("path must not be empty");
    }
    if !matches!(
        method.as_str(),
        "GET" | "POST" | "PUT" | "PATCH" | "DELETE" | "HEAD" | "OPTIONS"
    ) {
        bail!("unsupported HTTP method {method}");
    }

    let mut options = Options::default();
    let mut index = 0;
    while index < args.len() {
        let (flag, inline) = match args[index].split_once('=') {
            Some((flag, value)) if flag.starts_with("--") => (flag, Some(value.to_string())),
            _ => (args[index].as_str(), None),
        };
        match flag {
            "--payload" => {
                options.payload = Some(take_value(&args, &mut index, inline, flag)?);
            }
            "--form" => {
                options
                    .form
                    .push(parse_kv(&take_value(&args, &mut index, inline, flag)?)?);
            }
            "--query" => {
                options
                    .query
                    .push(parse_kv(&take_value(&args, &mut index, inline, flag)?)?);
            }
            "--header" => {
                options
                    .headers
                    .push(parse_kv(&take_value(&args, &mut index, inline, flag)?)?);
            }
            "--base" => {
                options.base = Some(take_value(&args, &mut index, inline, flag)?);
            }
            "--raw" => {
                if inline.is_some() {
                    bail!("--raw takes no value");
                }
                options.raw = true;
            }
            other => bail!("unexpected argument {other}"),
        }
        index += 1;
    }

    Ok((profile, method, path, options))
}

fn take_value(
    args: &[String],
    index: &mut usize,
    inline: Option<String>,
    flag: &str,
) -> Result<String> {
    if let Some(value) = inline {
        return Ok(value);
    }
    *index += 1;
    args.get(*index)
        .cloned()
        .ok_or_else(|| anyhow!("{flag} needs a value"))
}

fn parse_kv(raw: &str) -> Result<(String, String)> {
    let (key, value) = raw
        .split_once('=')
        .ok_or_else(|| anyhow!("expected K=V, got {raw}"))?;
    if key.is_empty() {
        bail!("empty key in {raw}");
    }
    Ok((key.to_string(), value.to_string()))
}

fn resolve_auth(auth: &Auth, secrets: &HashMap<String, String>) -> Result<AuthValue> {
    Ok(match auth {
        // An unauthenticated profile needs no secrets at all.
        Auth::None => AuthValue::None,
        Auth::Basic { username, password } => AuthValue::Basic(
            secret(secrets, username)?.to_string(),
            secret(secrets, password)?.to_string(),
        ),
        Auth::Bearer { token } => AuthValue::Bearer(secret(secrets, token)?.to_string()),
        Auth::Header { name, value } => AuthValue::Header(
            name.clone(),
            substitute(&secret(secrets, value)?, secrets),
        ),
        Auth::Query { name, value } => AuthValue::Query(
            name.clone(),
            substitute(&secret(secrets, value)?, secrets),
        ),
    })
}

fn secret<'a>(secrets: &'a HashMap<String, String>, key: &str) -> Result<&'a str> {
    secrets
        .get(key)
        .map(String::as_str)
        .ok_or_else(|| anyhow!("secret {key} missing from the sops file"))
}

fn build_url(
    profile: &Profile,
    path: &str,
    base_override: Option<&str>,
    query: &[(String, String)],
) -> Result<String> {
    let base = base_override.unwrap_or(&profile.base_url);
    let full = if path.starts_with("http://") || path.starts_with("https://") {
        path.to_string()
    } else {
        format!(
            "{}/{}",
            base.trim_end_matches('/'),
            path.trim_start_matches('/')
        )
    };
    let mut url = Url::parse(&full).with_context(|| format!("invalid URL {full}"))?;
    {
        let mut pairs = url.query_pairs_mut();
        for (key, value) in query {
            pairs.append_pair(key, value);
        }
    }
    Ok(url.to_string())
}

fn run_request(
    profile_name: &str,
    method: &str,
    path: &str,
    options: Options,
    config: &Config,
    raw: bool,
) -> Result<()> {
    let profile = config
        .profiles
        .get(profile_name)
        .ok_or_else(|| unknown_profile(profile_name, &config.profiles))?;
    let secrets = load_secrets(config, profile)?;

    // Placeholders resolve from plain non-secret vars and secrets; secrets win
    // on a name collision, and auth always resolves from secrets only.
    let mut values = profile.vars.clone();
    values.extend(secrets.clone());

    let auth = resolve_auth(&profile.auth, &secrets)?;
    let path = substitute(path, &values);

    let mut query: Vec<(String, String)> = options
        .query
        .iter()
        .map(|(key, value)| (key.clone(), substitute(value, &values)))
        .collect();
    if let AuthValue::Query(name, value) = &auth {
        query.push((name.clone(), value.clone()));
    }
    let url = build_url(profile, &path, options.base.as_deref(), &query)?;

    let mut request = ureq::request(method, &url).timeout(Duration::from_secs(60));
    for (name, value) in &profile.headers {
        request = request.set(name, value);
    }
    for (name, value) in &options.headers {
        request = request.set(name, &substitute(value, &values));
    }
    match &auth {
        AuthValue::None | AuthValue::Query(..) => {}
        AuthValue::Basic(username, password) => {
            let token = base64::engine::general_purpose::STANDARD
                .encode(format!("{username}:{password}"));
            request = request.set("Authorization", &format!("Basic {token}"));
        }
        AuthValue::Bearer(token) => {
            request = request.set("Authorization", &format!("Bearer {token}"));
        }
        AuthValue::Header(name, value) => {
            request = request.set(name, value);
        }
    }

    let result = if let Some(payload) = &options.payload {
        if !options.form.is_empty() {
            bail!("--payload and --form are mutually exclusive");
        }
        request
            .set("Content-Type", "application/json")
            .send_string(&substitute(payload, &values))
    } else if !options.form.is_empty() {
        let form: Vec<(&str, &str)> = options
            .form
            .iter()
            .map(|(key, value)| (key.as_str(), value.as_str()))
            .collect();
        request.send_form(&form)
    } else {
        request.call()
    };

    let (status, body) = match result {
        Ok(response) => (response.status(), response.into_string().unwrap_or_default()),
        Err(ureq::Error::Status(status, response)) => {
            (status, response.into_string().unwrap_or_default())
        }
        Err(ureq::Error::Transport(error)) => {
            return Err(anyhow!("transport error: {error}"));
        }
    };

    if status >= 400 {
        bail!("HTTP {status}: {body}");
    }
    print_body(&body, raw || options.raw)
}

fn print_body(body: &str, raw: bool) -> Result<()> {
    if raw {
        print!("{body}");
        if !body.ends_with('\n') {
            println!();
        }
        return Ok(());
    }
    match serde_json::from_str::<Value>(body) {
        Ok(value) => println!("{}", serde_json::to_string_pretty(&value)?),
        Err(_) => {
            print!("{body}");
            if !body.ends_with('\n') {
                println!();
            }
        }
    }
    Ok(())
}
