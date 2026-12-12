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

  # No asset hash exists before the first CI release. Fail only if someone
  # actually builds the default package, not when the flake is evaluated.
  hash = data.assets.${system} or lib.fakeHash;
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
