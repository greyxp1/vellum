# Vellum

Vellum is a small native Wayland overlay for drawing directly over the live desktop.

<img width="2560" height="1440" alt="image" src="https://github.com/user-attachments/assets/034a27fe-c17e-41c7-b7bf-9affadfaab09" />

Vellum began as a fork of [Chameleos](https://github.com/Treeniks/chameleos) by Thomas Lindae.

## Compatibility

- **Full support:** niri, Sway, Hyprland, river, labwc, COSMIC, Wayfire
- **No screen freeze:** KDE Plasma
- **Not supported:** GNOME, Weston

<details>
<summary>Protocol requirements</summary>

| Feature | Protocol |
|---|---|
| Overlay | [`wlr-layer-shell-unstable-v1`](https://wayland.app/protocols/wlr-layer-shell-unstable-v1) |
| Per-workspace annotations | [`ext-workspace-v1`](https://wayland.app/protocols/ext-workspace-v1) |
| Screen freeze | [`ext-image-copy-capture-v1`](https://wayland.app/protocols/ext-image-copy-capture-v1), [`ext-image-capture-source-v1`](https://wayland.app/protocols/ext-image-capture-source-v1) |
| Fractional scaling | [`fractional-scale-v1`](https://wayland.app/protocols/fractional-scale-v1), [`viewporter`](https://wayland.app/protocols/viewporter) |
| Cursor shapes | [`cursor-shape-v1`](https://wayland.app/protocols/cursor-shape-v1) |
| Drawing tablets | [`tablet-v2`](https://wayland.app/protocols/tablet-v2) |
| IME text input | [`text-input-unstable-v3`](https://wayland.app/protocols/text-input-unstable-v3) |

Compare compositor support in the [Wayland Protocols Table](https://absurdlysuspicious.github.io/wayland-protocols-table/).

</details>

## Installation

On NixOS, use the [NixOS module from nixpkgs](https://search.nixos.org/options?channel=unstable&query=vellum&type=options) for released versions.

<details>
<summary>NixOS flake (master)</summary>

```nix
{
  imports = [inputs.vellum.nixosModules.default];

  # Optionally add cache settings for pre-built binaries.
  nix.settings = {
    extra-substituters = ["https://greyxp1.cachix.org"];
    extra-trusted-public-keys = ["greyxp1.cachix.org-1:hUnQC8sjfKykPgkFdcXiuv4xjiISuWnBnPfW2F2df3k="];
  };

  services.vellum = {
    enable = true;
    # Reduce driver memory use on NVIDIA. Disables software fallback.
    # graphicsDriver = "nvidia";
  };
}
```

</details>

<details>
<summary>From source</summary>

Install the dependencies for your distribution:

**Arch**

```sh
sudo pacman -S --needed base-devel git rust wayland libxkbcommon fontconfig mesa vulkan-icd-loader
```

**Debian 13+**

```sh
sudo apt install build-essential git pkg-config rustup libwayland-dev libxkbcommon-dev libfontconfig-dev libgbm-dev libvulkan1
rustup default stable
```

**Fedora**

```sh
sudo dnf install cargo gcc git pkgconf-pkg-config wayland-devel libxkbcommon-devel fontconfig-devel mesa-libgbm-devel vulkan-loader
```

Build and install to `~/.local`:

```sh
git clone https://github.com/greyxp1/vellum
cd vellum
cargo xtask install
```

</details>

## Usage

The [wiki](https://github.com/greyxp1/vellum/wiki) documents the latest release. For `master`, see [docs/](docs/).

Run `vellum &` and bind `vellum toggle` to a compositor shortcut. For example, in niri:

```kdl
Mod+A { spawn "vellum" "toggle"; }
```

<details>
<summary>Running as a systemd user service</summary>

Save this as `~/.config/systemd/user/vellum.service`:

```ini
[Unit]
Description=Vellum screen annotation overlay
After=graphical-session.target
PartOf=graphical-session.target

[Service]
Type=exec
ExecStart=%h/.local/bin/vellum
Restart=on-failure

[Install]
WantedBy=graphical-session.target
```

Enable the service:

```sh
systemctl --user enable --now vellum.service
```

</details>
