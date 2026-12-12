{
  lib,
  stdenvNoCC,
  fetchurl,
}:

let
  data = builtins.fromJSON (builtins.readFile ./version.json);
  system = stdenvNoCC.hostPlatform.system;

  asset =
    {
      x86_64-linux = "api-wrapper-linux-x86_64";
    }
    .${system} or (throw "api-wrapper: unsupported system ${system}");

  hash =
    data.assets.${system} or (throw ''
      api-wrapper: no published asset for ${system} yet.
      Run the Release workflow (or build .#static) and commit the updated version.json.
    '');
in
stdenvNoCC.mkDerivation {
  pname = "api-wrapper";
  version = data.version;

  # Static musl binary with zero /nix/store references, so a plain fixed-output
  # fetch is enough.
  src = fetchurl {
    url = "https://github.com/atomic-235/api-wrapper-flake/releases/download/v${data.version}/${asset}";
    inherit hash;
  };

  dontUnpack = true;

  installPhase = ''
    runHook preInstall
    install -Dm755 "$src" "$out/bin/api-wrapper"
    runHook postInstall
  '';

  meta = with lib; {
    description = "Generic authenticated HTTP client: secrets on stdin, raw API requests on argv (static release binary)";
    homepage = "https://github.com/atomic-235/api-wrapper-flake";
    license = licenses.mit;
    platforms = [ "x86_64-linux" ];
    mainProgram = "api-wrapper";
  };
}
