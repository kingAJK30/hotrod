# What the NixOS and the Home Manager module share.
{ lib, pkgs, self }:
let
  toml = pkgs.formats.toml { };
in
{
  options = {
    enable = lib.mkEnableOption "Hotrod, a local-first desktop agent";
    package = lib.mkOption {
      type = lib.types.package;
      default = self.packages.${pkgs.stdenv.hostPlatform.system}.default;
      defaultText = lib.literalExpression "hotrod.packages.\${system}.default";
      description = "The Hotrod package to use.";
    };
    settings = lib.mkOption {
      type = toml.type;
      default = { };
      example = lib.literalExpression ''{ model.name = "qwen3.5:9b"; hidden = [ "Documents/private" ]; }'';
      description = "Settings for `~/.config/hotrod/config.toml`. See the README for all of them.";
    };
  };

  file = settings: toml.generate "hotrod.toml" settings;

  service = package: {
    description = "Hotrod desktop agent";
    exec = "${package}/bin/hotrod-daemon";
    settings = {
      Restart = "on-failure";
      RestartSec = 5;
      UMask = "0077";
      # A command that uses up the memory ends alone, without taking the service along.
      OOMPolicy = "continue";
    };
  };
}
