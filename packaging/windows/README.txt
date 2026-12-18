HaCARs: a game about reverse engineering the CAN bus of cars

  hacars.exe       plays it, right from this folder. Keep hacars.pak next to it: the
                   music and the pictures are in there.

It needs 64-bit Windows 10 or 11 and a graphics card with DirectX 12 or Vulkan, which
nearly every computer from the last ten years has. If no window comes up, update the
driver of your graphics card. If it isn't smooth, try Low in the settings.

Windows may say that it protected your PC, because the program isn't signed. Click
"More info" and then "Run anyway".

Your saves are in %APPDATA%\hacars (paste that into the Explorer's address bar).

Also here:
  hacars_server.exe  runs the worlds for several players on a network. Use the one
                     that came with your game: others may not understand it. The first
                     time it runs, Windows asks whether it may use the network: allow it
                     on private networks, or nobody else can join.
  hacars-cli.exe     prints the traffic of a simulated car, like candump

Each of them explains itself with --help, in a Command Prompt or PowerShell.

On Linux the game can connect the car's bus to SocketCAN, so that candump, cansend and
SavvyCAN join in while you play. Windows has no SocketCAN, so here everything happens
inside the game; the rest of it is the same.

CREDITS.md says where the music and the pictures come from, and THIRD-PARTY.txt has the
licences of the libraries.

HaCARs is free for non-commercial use under the PolyForm Noncommercial License 1.0.0
(LICENSE.md). Commercial use needs an agreement with its author: NOTICE.md says more.
