self:
{ config, lib, pkgs, ... }:
let
  cfg = config.services.hotrod;
  shared = import ./settings.nix { inherit lib pkgs self; };
  service = shared.service cfg.package;
  models = [ (cfg.settings.model.name or "gemma4:12b") "nomic-embed-text" ];
in
{
  options.services.hotrod = shared.options // {
    ollama = lib.mkOption {
      type = lib.types.bool;
      default = true;
      description = "Also turn on Ollama and download the models Hotrod uses. Turn this off if you use another model server.";
    };
  };

  config = lib.mkIf cfg.enable {
    environment.systemPackages = [ cfg.package ];
    # Settings in the user's own file come before these.
    environment.etc."hotrod/config.toml" = lib.mkIf (cfg.settings != { }) { source = shared.file cfg.settings; };
    systemd.user.services.hotrod = {
      inherit (service) description;
      wantedBy = [ "default.target" ];
      restartTriggers = lib.optional (cfg.settings != { }) (shared.file cfg.settings);
      serviceConfig = service.settings // { ExecStart = service.exec; };
      # Not for root or for users of system services.
      unitConfig.ConditionUser = "!@system";
    };
    # As defaults, so that these join or give way to what the user has, and never replace it.
    services.ollama = lib.mkIf cfg.ollama {
      enable = lib.mkDefault true;
      loadModels = lib.mkDefault models;
    };
    warnings = lib.optional (cfg.ollama && !lib.all (m: lib.elem m config.services.ollama.loadModels) models)
      "Hotrod needs ${lib.concatStringsSep " and " models} in services.ollama.loadModels, or run `ollama pull` for each.";
  };
}
