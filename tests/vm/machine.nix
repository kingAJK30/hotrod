# A small NixOS computer for tests, with a user, sound and the Hotrod service.
{ hotrod, modelUrl }:
{ pkgs, ... }:
{
  virtualisation = { memorySize = 4096; cores = 4; diskSize = 4096; };
  users.users.alex = {
    isNormalUser = true;
    password = "hunter2";
    extraGroups = [ "wheel" "systemd-journal" ];
    linger = true;
  };
  security.polkit.enable = true;
  security.rtkit.enable = true;
  services.pipewire = { enable = true; pulse.enable = true; wireplumber.enable = true; };
  # Without sound hardware PipeWire has no outputs, so give it one.
  services.pipewire.extraConfig.pipewire."50-outputs"."context.objects" = [{
    factory = "adapter";
    args = {
      "factory.name" = "support.null-audio-sink";
      "node.name" = "hdmi";
      "node.description" = "Monitor HDMI Stereo";
      "media.class" = "Audio/Sink";
      "audio.position" = "FL,FR";
    };
  }];
  environment.systemPackages = [ hotrod pkgs.git pkgs.nodejs pkgs.python3 pkgs.pulseaudio pkgs.curl ];
  systemd.user.services.hotrod = {
    wantedBy = [ "default.target" ];
    serviceConfig.ExecStart = "${hotrod}/bin/hotrod-daemon";
  };
  systemd.tmpfiles.rules = [
    "d /home/alex/.config 0755 alex users"
    "d /home/alex/.config/hotrod 0700 alex users"
    "f+ /home/alex/.config/hotrod/config.toml 0600 alex users - [model]\\nurl = \"${modelUrl}\"\\n"
  ];
}
