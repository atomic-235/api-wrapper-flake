use std::collections::HashMap;
use std::io::Read;
use std::path::PathBuf;
use std::time::Duration;

use anyhow::{anyhow, bail, Context, Result};
use base64::Engine;
use clap::{Parser, Subcommand};
use serde::Deserialize;
use serde_json::Value;
use url::Url;

/// Generic authenticated HTTP client. Secrets arrive as JSON on stdin, piped
/// from `sops decrypt`; the caller only supplies profile, method and path.
#[derive(Parser)]
#[command(
    name = "api-wrapper",
    version,
    about,
    after_help = "Raw requests: api-wrapper <profile> <METHOD> <path> [--payload JSON] [--form K=V] [--query K=V] [--header K=V] [--base URL] [--raw]\n\nSecrets: sops decrypt --output-type json <file> | api-wrapper ...\n\n{NAME} placeholders in path, query, headers, form values and payload are\nreplaced from the stdin JSON."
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

#[derive(Deserialize, Clone)]
struct Profile {
    base_url: String,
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
    let profiles = load_profiles(&path)?;

    match cli.command {
        Command::Profiles => {
            let mut names: Vec<&String> = profiles.keys().collect();
            names.sort();
            for name in names {
                let profile = &profiles[name];
                println!(
                    "{name:<12} {}  {}",
                    profile.base_url,
                    auth_summary(&profile.auth)
                );
            }
        }
        Command::Show { profile } => {
            let entry = profiles
                .get(&profile)
                .ok_or_else(|| unknown_profile(&profile, &profiles))?;
            println!("profile   {profile}");
            println!("base_url  {}", entry.base_url);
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
            run_request(&profile_name, &method, &path, options, &profiles, cli.raw)?;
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

fn load_profiles(path: &PathBuf) -> Result<HashMap<String, Profile>> {
    let raw = std::fs::read_to_string(path)
        .with_context(|| format!("read profiles from {}", path.display()))?;
    let value: Value = serde_json::from_str(&raw)
        .with_context(|| format!("parse profiles JSON from {}", path.display()))?;

    // Accept both {"profiles": {...}} and a bare profile map.
    let map = value.get("profiles").cloned().unwrap_or(value);
    serde_json::from_value(map).with_context(|| format!("parse profiles in {}", path.display()))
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

fn read_secrets() -> Result<HashMap<String, String>> {
    let mut raw = String::new();
    std::io::stdin()
        .read_to_string(&mut raw)
        .context("read secrets from stdin")?;
    if raw.trim().is_empty() {
        bail!("no secrets on stdin: pipe `sops decrypt --output-type json <file>` into api-wrapper");
    }
    let value: Value = serde_json::from_str(&raw).context("parse secrets JSON from stdin")?;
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

fn secret<'a>(secrets: &'a HashMap<String, String>, key: &str) -> Result<&'a str> {
    secrets
        .get(key)
        .map(String::as_str)
        .ok_or_else(|| anyhow!("secret {key} missing from stdin JSON"))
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
    profiles: &HashMap<String, Profile>,
    raw: bool,
) -> Result<()> {
    let profile = profiles
        .get(profile_name)
        .ok_or_else(|| unknown_profile(profile_name, profiles))?;
    let secrets = read_secrets()?;

    let auth = resolve_auth(&profile.auth, &secrets)?;
    let path = substitute(path, &secrets);

    let mut query: Vec<(String, String)> = options
        .query
        .iter()
        .map(|(key, value)| (key.clone(), substitute(value, &secrets)))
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
        request = request.set(name, &substitute(value, &secrets));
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
            .send_string(&substitute(payload, &secrets))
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
