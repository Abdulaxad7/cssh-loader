# cssh desktop

A desktop in your browser for servers you reach over SSH. The server only needs `sshd` with SFTP. Nothing is installed on it unless you want to run its graphical programs.

## Run

    ./run.sh

Then open the link it prints. The link holds a new access token on each start. `CSSH_PORT` changes the port (default 7070).

Needs a Rust toolchain with the `wasm32-unknown-unknown` target, and `trunk`.

## Servers

The sign-in screen lists the servers you saved and every named host in `~/.ssh/config`. OpenSSH itself reads the config (`ssh -G`), so patterns, `Include`, `Match` and `ProxyJump` behave as in a terminal. `ProxyCommand` is not supported.

Saved servers live in `~/.config/cssh-desktop/servers.json`, without passwords.

## Files

Ctrl-click (Cmd-click on a Mac) and Shift-click select several items. Ctrl+A, C, X and V work as usual, also between two Files windows. Copies run on the server itself, and pasting never overwrites a file.

Drag files onto a folder, another Files window, the sidebar, the Trash or a Terminal. Dragging moves them; hold Ctrl (Option on a Mac) to copy.

Delete moves files to the Trash on the server, the same one Ubuntu's desktop uses, and Ctrl+Z (Cmd+Z) brings them back. They take up disk space until you empty it. Files on another disk than your home folder can only be deleted permanently.

The right-click menu also has Compress (`.tar.gz`), Extract Here, Properties with permissions, and Disk Usage.

## Administration

Software (Ubuntu and Debian only), the hostname, time zone and users in Settings, and Restart or Power Off all need administrator rights. Each opens a Terminal with the command, and `sudo` asks for your password there. The desktop never sees or stores it. Restart and Power Off first ask you to type the server's name.

## Web Browser

A real browser that works as if it sat on the server: `localhost:3000` is the server's own port 3000, and private addresses such as `10.0.0.5` are the server's network. The start page lists the ports in use. Type an address, or words to search with DuckDuckGo.

It needs Google Chrome, Chromium, Brave or Edge on this computer, and nothing on the server. The desktop runs a hidden copy of it, separate from your own, sends all its traffic through SSH, and shows it in the window. `CSSH_BROWSER` sets the path if yours is somewhere else. The server must allow SSH forwarding (`AllowTcpForwarding`, on by default).

- Downloads go to `~/Downloads` on the server. Pages that ask for a file get one from the server.
- Sign-ins are kept for each server in `~/.config/cssh-desktop/browser`. **Clear Browsing Data** on the start page removes them.
- Date and colour pickers do not open, nor do drop-down lists inside embedded content from another site. The keyboard works in both.
- While it runs, other programs on this computer can use the server's network through a random port on 127.0.0.1, as with `ssh -D`.

| To do this | Use |
| --- | --- |
| Go to the address bar | Cmd+L, or Ctrl+L |
| Find in page | Cmd+F, or Ctrl+F |
| Reload | Cmd+R, Ctrl+R or F5 |
| Back, forward | Cmd+[ and Cmd+], or Alt+Left and Alt+Right |

## Linux programs

Graphical programs installed on the server, such as Telegram, open in windows of the desktop. Start them from **Activities**, or type their name in a Terminal.

A server has no screen, so the first time the desktop offers to install a virtual one (Ubuntu and Debian only, about 300 MB on disk): TigerVNC, Openbox and a few small tools. The command runs in a Terminal, where you approve it. Terminals that were already open cannot use the screen, so start programs from a new one.

- The screen listens on a private socket file, not on the network, and its picture comes through SSH. The server must allow `AllowStreamLocalForwarding` (on by default).
- Programs started from Activities get a window each. Those started in Terminals share one, with a button for each when several are open.
- On a Mac, Cmd works as Ctrl inside them, so Cmd+C, V and S do what you expect.
- They end when you disconnect. There is no sound.
- Some programs refuse to run as root, or warn about it.

## Trackpad and keyboard

| To do this | Use |
| --- | --- |
| See all windows and apps | **Activities**, Cmd (or Super) twice, or swipe up with two fingers on the background |
| Fill half the screen | Drag a window to the left or right edge, or Ctrl+Cmd+Left/Right |
| Fill the whole screen | Drag a window to the top, double-click its title, or Ctrl+Cmd+Up |
| Back to its own size, then minimise | Ctrl+Cmd+Down |
| Open a menu | Two-finger click, right-click, or Ctrl-click on a Mac |
| New tab in Files or Terminal | `+` in the title bar, or Ctrl+Shift+T |
| Move between tabs | Swipe sideways with two fingers (not over a web page), Ctrl+PageUp/PageDown, or Alt+1 to Alt+9 (Option on a Mac) |
| Close a tab, or a window with one tab | Ctrl+Shift+W, or Cmd+W in full screen on a Mac |
| New tab, new window | Cmd+T, Cmd+N in full screen on a Mac |
| Move between windows | Swipe sideways with two fingers over the dock, top bar or background |
| Copy and paste in Terminal | Right-click menu, Ctrl+Shift+C and V, or Cmd+C and V on a Mac |
| Switch windows | Alt+Tab (Option+Tab on a Mac), and Shift to go back |
| Move to the Trash in Files | Delete, or Cmd+Backspace on a Mac |
| Undo that | Ctrl+Z, or Cmd+Z on a Mac |
| Delete permanently in Files | Shift+Delete. It always asks first |
| Parent folder in Files | Backspace |

Three-finger gestures belong to the operating system, and browsers never receive them. Cmd+W, Cmd+T and Cmd+N belong to the browser, except in full screen: click **Full Screen** in the top bar or press Ctrl+Cmd+F, and they work on the desktop's windows. Hold Escape to leave. The browser's own full screen (the green button) does not hand the keys over. This needs Firefox 151 or later, Safari 26.4 or later, or Chrome.

Outside full screen, the browser asks before Cmd+W or a reload ends a session.

## Layout

| Folder | Role |
| --- | --- |
| `crates/protocol` | Messages shared by both sides |
| `crates/gateway` | Local server: SSH, SFTP, access checks |
| `crates/desktop` | The desktop, in Rust compiled to WebAssembly. `vendor` holds xterm.js (MIT) and noVNC (MPL-2.0) |

The browser talks to the gateway over one WebSocket, plus one for each virtual screen, and the gateway talks SSH to the server. File transfers use plain HTTP to the gateway.

## Security

- The gateway listens on 127.0.0.1 only. Do not put it behind a public proxy: whoever reaches it can use your ssh-agent.
- Host keys are checked against `~/.ssh/known_hosts`. New hosts need your approval, and a changed key is always refused.
- Passwords and passphrases are never stored.

## Test

    ./test.sh

Needs Docker. It starts two throwaway servers, one of them Ubuntu with systemd (in a privileged container), and removes them afterwards.
