HaCARs: a game about reverse engineering the CAN bus of cars

To install it, drag HaCARs onto Applications.

It needs a Mac with Apple Silicon (M1 or later) and macOS 14.2 or later. If it isn't
smooth, try Low in the settings.

macOS may say that it can't check HaCARs for malicious software, because this copy isn't
notarized by Apple. Click "Done", open System Settings > Privacy & Security, scroll down
and click "Open Anyway". On macOS 14 it's enough to Control-click HaCARs and
choose "Open". You only have to do it once.

When you join a server, macOS may ask whether HaCARs may find devices on your local
network. Allow it, or it can't reach a server near you.

Your saves are in ~/Library/Application Support/hacars (in the Finder: Go > Go to Folder).

In the folder "Command line tools":
  hacars_server    runs the worlds for several players on a network. Use the one that
                   came with your game: others may not understand it.
  hacars-cli       prints the traffic of a simulated car, like candump

Each of them explains itself with --help, in the Terminal. Copy the folder off the disk
image first. If macOS refuses to run them, this allows it:

  xattr -dr com.apple.quarantine "Command line tools"

On Linux the game can connect the car's bus to SocketCAN, so that candump, cansend and
SavvyCAN join in while you play. macOS has no SocketCAN, so here everything happens
inside the game; the rest of it is the same.

CREDITS.md says where the music and the pictures come from, and THIRD-PARTY.txt has the
licences of the libraries.

HaCARs is free for non-commercial use under the PolyForm Noncommercial License 1.0.0
(LICENSE.md). Commercial use needs an agreement with its author: NOTICE.md says more.
