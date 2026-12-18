HaCARs: a game about reverse engineering the CAN bus of cars

  ./hacars         plays it, right from this folder
  ./install.sh     adds it to your menu (no root needed; --remove undoes it)

It needs 64-bit x86 Linux from 2022 or later (glibc 2.35), a graphics driver with Vulkan,
and ALSA (libasound) for sound. Nearly every desktop has all of them. If no window comes up, install
Vulkan for your graphics chip: mesa-vulkan-drivers on Debian, Ubuntu and Fedora,
vulkan-radeon or vulkan-intel on Arch. If it isn't smooth, try Low in the settings.

Your saves are in ~/.local/share/hacars.

Also here:
  hacars_server          runs the worlds for several players on a network. Use the one
                         that came with your game: others may not understand it.
  hacars-cli             prints the traffic of a simulated car, like candump
  scripts/setup-vcan.sh  creates vcan0, so that candump, cansend and SavvyCAN can join
                         in while you play (uses sudo)

Each of them explains itself with --help. CREDITS.md says where the music and the
pictures come from, and THIRD-PARTY.txt has the licences of the libraries.

HaCARs is free for non-commercial use under the PolyForm Noncommercial License 1.0.0
(LICENSE.md). Commercial use needs an agreement with its author: NOTICE.md says more.
