#!/bin/sh
# Mirror of dotfiles/nix/home/scripts.nix's telegram wrapper, for non-Nix use.
# Adjust the group file, then: chmod +x wrapper.sh
set -eu
sops decrypt --output-type json "${API_WRAPPER_SECRETS:-$HOME/projects/personal/dotfiles/nix/secrets/twilio.yaml}" \
  | api-wrapper "$@"
