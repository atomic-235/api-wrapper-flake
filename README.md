# api-wrapper-flake

A generic authenticated HTTP client. The profile names a sops file; the Rust
binary runs `sops decrypt`, applies auth, and sends a raw request. There is no
shell wrapper — config resolution and secret handling live in the binary.

Secrets never enter argv, the environment, or the output.

## Model

- **Config** (`profiles.json`): `secrets_root` plus a map of profiles.
- **Profile**: `base_url`, `secrets` (sops filename, relative to the root),
  `auth`, default `headers`.
- **Request**: `api-wrapper <profile> <METHOD> <path> [options]`.
- **Secrets**: the binary resolves `secrets_root/<profile.secrets>`, runs
  `sops decrypt --output-type json <file>`, and parses the result. JSON on
  stdin overrides the file (explicit `sops decrypt | api-wrapper`, or tests).
- **Placeholders**: `{NAME}` in path, query, headers, form values and payload
  are replaced from the profile's `vars` (plain, non-secret) plus the decrypted
  secrets; secrets win on a name collision. The caller never needs to know the
  account SID or key.

## Config

Default path: `$API_PROFILES`, else `$XDG_CONFIG_HOME/api-wrapper/profiles.json`,
else `~/.config/api-wrapper/profiles.json`. See `profiles.example.json`.

```json
{
  "secrets_root": "~/projects/personal/dotfiles/nix/secrets",
  "profiles": {
    "twilio": {
      "base_url": "https://api.twilio.com",
      "secrets": "twilio.yaml",
      "vars": { "TWILIO_ACCOUNT_SID": "AC_PLACEHOLDER" },
      "auth": {
        "type": "basic",
        "username": "TWILIO_API_KEY",
        "password": "TWILIO_API_SECRET"
      },
      "headers": { "Accept": "application/json" }
    }
  }
}
```

`secrets` is a filename relative to `secrets_root`; absolute paths and `..` are
rejected. `vars` holds non-secret values usable in placeholders (account ids,
project ids). Auth types: `none`, `basic` (`username`, `password`), `bearer`
(`token`), `header` (`name`, `value`), `query` (`name`, `value`). Every
referenced name is a key in the decrypted sops file. A profile with no `secrets`
makes no sops call.

## Secrets

One dedicated file per provider. Twilio has **two credentials** plus an
identifier that is not a secret:

```yaml
TWILIO_API_KEY: SK...
TWILIO_API_SECRET: ...
```

`TWILIO_ACCOUNT_SID` (`AC...`) is the resource identifier in the URL path, not a
credential. It can live in `vars` (plaintext) or in the sops file alongside the
two secrets; placeholders resolve from both.

`sops` and `age-plugin-yubikey` must be on `PATH`; decryption follows the
YubiKey policy in `.sops.yaml`. The binary never prints the decrypted object:
`profiles`/`show` print key names only, and errors do not echo secrets.

## Usage

```bash
# List profiles / inspect one (key names only, never values)
api-wrapper profiles
api-wrapper show twilio

# Account and balance
api-wrapper twilio GET '/2010-04-01/Accounts/{TWILIO_ACCOUNT_SID}.json'
api-wrapper twilio GET '/2010-04-01/Accounts/{TWILIO_ACCOUNT_SID}/Balance.json'

# Lookup (basic free; line type $0.008, line status $0.007, caller name $0.01 US-only)
api-wrapper twilio-lookups GET '/PhoneNumbers/%2B971502660212?Fields=line_type_intelligence,line_status'

# Voice: speak a message (form-encoded, TwiML body)
api-wrapper twilio POST '/2010-04-01/Accounts/{TWILIO_ACCOUNT_SID}/Calls.json' \
    --form From=+16105357599 \
    --form To=+971567466465 \
    --form 'Twiml=<Response><Say voice="alice">Alarm</Say></Response>'

# Verify OTP
api-wrapper twilio-verify POST '/Services/VAxxxxxxxxxxxxxxxx/Verifications' \
    --form To=+971567466465 --form Channel=sms

# Pricing
api-wrapper twilio-pricing GET '/Voice/Countries/AE'
```

Options: `--payload JSON`, `--form K=V` (repeatable), `--query K=V`,
`--header K=V`, `--base URL` (override profile base), `--raw`.

Output is pretty-printed JSON when the response parses as JSON, otherwise raw.
HTTP errors print `HTTP <status>: <body>` and exit non-zero.

**Direct stdin** still works and takes precedence over the sops file:

```bash
sops decrypt --output-type json secrets/twilio.yaml \
  | api-wrapper twilio GET '/2010-04-01/Accounts/{TWILIO_ACCOUNT_SID}/Balance.json'
```

## Install

```nix
{
  inputs.api-wrapper-flake.url = "github:atomic-235/api-wrapper-flake";
}
```

```nix
{ inputs, pkgs, ... }:
{
  home.packages = [ inputs.api-wrapper-flake.packages.${pkgs.system}.default ];
}
```

The binary shells out to `sops`, so `sops` and `age-plugin-yubikey` must be
installed. No wrapper script is needed.

## dotfiles integration

The package is installed directly and the config is Nix-managed; the binary
handles the rest:

```nix
# nix/home/scripts.nix
home.packages = [ apiWrapperPkg ];

xdg.configFile."api-wrapper/profiles.json".text = builtins.toJSON {
  secrets_root = "${config.home.homeDirectory}/projects/personal/dotfiles/nix/secrets";
  profiles = {
    twilio = {
      base_url = "https://api.twilio.com";
      secrets = "twilio.yaml";
      auth = {
        type = "basic";
        username = "TWILIO_API_KEY";
        password = "TWILIO_API_SECRET";
      };
      headers = { Accept = "application/json"; };
    };
  };
};
```

## Adding a provider

1. Create `secrets/<name>.yaml` with `sops secrets/<name>.yaml`.
2. Add a profile with `"secrets": "<name>.yaml"` and the auth block.
3. Done — no code or wrapper changes.

## Security notes

- The sops file is chosen by the user-owned config, never by argv or an
  environment variable.
- Paths are relative to `secrets_root`; absolute paths and `..` are rejected.
- Do not point a profile at a broad group (`personal.yaml`, `ai.yaml`): the
  binary holds the whole decrypted file in memory for the request.
- API keys restrict products, not destinations. A voice-enabled key can dial
  any number the account's geo permissions allow.

## Known gaps

- One request per invocation; no pagination helpers.
- No multipart/file uploads.
- No retries or OAuth token refresh.
- Auth is applied verbatim; provider-specific signing (AWS SigV4, OAuth1) is
  out of scope.
