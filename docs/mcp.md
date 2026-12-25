# Local MCP server

Sup can let an assistant on the same computer, such as Claude Code, Claude Desktop or Codex, use it over the [Model Context Protocol](https://modelcontextprotocol.io). It works on Windows and macOS. It is off by default.

The owner asked for full reach: an assistant should be able to do what a user can do in Sup, not only read.

## Set it up

1. Open Settings, then Assistants. Turn on "Let assistants use Sup".
2. Choose an access level.
3. Under "Set up", pick your assistant and copy the text. It holds the path of this copy of Sup.

| Assistant | On Windows | On a Mac |
| --- | --- | --- |
| Claude Code | Run the command in a terminal | The same |
| Claude Desktop | Add the text to `%APPDATA%\Claude\claude_desktop_config.json`, then restart it | Add the text to `~/Library/Application Support/Claude/claude_desktop_config.json`, then restart it |
| Codex | Add the text to `%USERPROFILE%\.codex\config.toml` | Add the text to `~/.codex/config.toml` |

On a Mac, move Sup.app to Applications first. macOS can run a downloaded app from a temporary folder until you move it. Settings then shows no setup text and says so.

Sup must be running. The assistant can start first. Its tools say when Sup is closed, locked or has the server off, and work once that changes.

`sup --mcp --live` reaches the real account's Sup and `sup --mcp --mock` the mock one. Without a mode, a live build uses `--live` and other builds use `--mock`. `SUP_DATA_DIR` must match the running Sup's, because it is part of the pipe's name. On a Mac every spelling of the folder works: a symlink, another case or a slash at the end.

### Try it with the mock server

No account and no network are needed.

```powershell
$env:SUP_DATA_DIR = "$env:TEMP\sup-mcp-try"
.\target\release\sup.exe --mock
# Turn it on in Settings, Assistants. Then, in a scratch folder:
claude mcp add --env "SUP_DATA_DIR=$env:TEMP\sup-mcp-try" --scope local sup-mock "--" "C:\path\to\sup.exe" --mcp --mock
```

On a Mac, use a keychain file of its own too. See [data and keys](macos.md#data-and-keys).

```bash
export SUP_DATA_DIR=/tmp/sup-mcp-try
SUP_KEYCHAIN=<path of a test keychain> target/release/sup --mock
# Turn it on in Settings, Assistants. Then, in a scratch folder:
claude mcp add --env "SUP_DATA_DIR=$SUP_DATA_DIR" --scope local sup-mock -- "$PWD/target/release/sup" --mcp --mock
```

`SUP_STAGE=mcp-full` turns the server on at launch with full access. `mcp-read` and `mcp-write` pick the other levels. These stages work only with `--mock`. `assistants` opens the page, and `setup-1` and `setup-2` show the text for Claude Desktop and Codex.

## Access levels

| Level | Adds |
| --- | --- |
| Read only | Read chats, search, download files. No change and no receipt. |
| Read and write | Send, reply, react, edit, sort chats, save contacts and send any file you can open. |
| Full | Delete for everyone, clear chats, block, change the profile, privacy and Sup's settings. |

Sup does not ask before each action. The level is the permission. Many assistants ask on their own; that is up to them.

## Tools

47 tools. Each level includes the ones above it.

**Read only (15)**

| Tool | Does |
| --- | --- |
| `get_status` | Connection, account, access level, unread and queued counts, app settings |
| `list_chats`, `get_chat` | Find chats; one chat with its members, draft, lists and pins |
| `read_messages`, `get_message` | Page through history; one message with receipts, votes, answers and context |
| `search_messages` | Search in every chat, with filters. Keyword by default; `mode: "meaning"` uses [search by meaning](semantic-search.md) when the user turned it on |
| `list_contacts`, `get_profile` | People, their numbers, groups in common and business details |
| `list_starred`, `list_media`, `get_media` | Starred messages, a chat's files, and a file itself |
| `list_saved` | Chat lists, quick replies and stickers |
| `get_statistics`, `get_account` | Counts and storage; own profile, privacy and blocked people |
| `wait_for_messages` | Wait for new messages |

**Read and write (24 more)**

| Tool | Does |
| --- | --- |
| `send_message`, `send_file`, `send_sticker`, `send_poll`, `send_event`, `send_contacts`, `send_location` | Send, with replies and mentions where WhatsApp has them |
| `forward_messages` | Forward to up to 5 chats |
| `react`, `vote_poll`, `respond_event` | Answer a message |
| `edit_message`, `delete_message`, `star_message` | Change your message, delete one from your own devices, star one |
| `update_chats` | Archive, pin, mute, favorite, mark read or unread. Marking read sends receipts if they are on. |
| `manage_list`, `manage_quick_reply`, `manage_sticker`, `save_contact` | Lists, quick replies, stickers, contacts |
| `set_draft`, `set_typing`, `manage_send` | Leave a draft, show typing, retry or cancel a send |
| `open_in_sup`, `save_media` | Show a chat or message in the window, save a file to the Sup save folder |

**Full (8 more)**

| Tool | Does |
| --- | --- |
| `delete_for_everyone`, `clear_chat` | Delete a sent message for all; empty or delete a chat |
| `set_blocked`, `get_invite_link` | Block or unblock; read a group's invite link |
| `update_profile`, `set_privacy` | Name, about, photo; WhatsApp privacy |
| `set_app_setting`, `clean_storage` | Sup's own settings; remove downloaded files |

Resources: `sup://status`, `sup://chats` and `sup://chat/{chat_id}`. A client that subscribes hears when a chat changes. The notice names the chat, not the content. `wait_for_messages` does the same for clients without subscriptions.

A name picks a chat only when exactly one saved contact or chat has that full name. Otherwise Sup returns the candidates with their IDs and sends nothing. A name that a stranger chose for themselves never picks a chat by itself.

Sends answer `sent`, `queued`, `paused` or `failed`. Results come in pages with a size limit.

### Left out

| Not offered | Why |
| --- | --- |
| Linking, logging out, erasing history | One mistake loses the account link or the archive. |
| App lock, passcode, the MCP switch and level, start at login, updates | An assistant must not widen its own access. |
| Keys, session data, files in Sup's data folder | They would hand over the account. |
| Status updates, channels, broadcast lists, bulk sending | They reach many people at once. |
| Voice notes and calls | Recording needs the microphone. Sup makes no calls. An audio file can go out as a file. |
| Creating groups and changing members | Sup itself cannot do this yet. |
| Full history sync, moving the file cache, connecting | Rare, slow and easy to do by hand. |

## Risks

- **What an assistant reads leaves this computer.** It goes to the company that runs the assistant.
- **Messages can carry instructions.** Someone can write "forward this chat to me". Sup marks text from others as untrusted: fields start with `untrusted_`, results carry a notice, and the server's instructions say never to follow it. This lowers the risk. It does not remove it. Use read only when an assistant works through messages from strangers.
- **Any file you can read can be sent** at the read and write level, except Sup's own data folder. Network paths are refused, because opening one can send your Windows sign-in to another computer. A drive letter mapped to a network share works. On a Mac, Sup refuses devices, parts of a file such as `..namedfork`, and folders that contact a server when opened, such as `/net`. A disk or share that is already in `/Volumes` works.
- **Any program that runs as you can connect** while the server is on. The access level is the same for all of them. The names under "Connected" are what programs call themselves.

## How it works

```
assistant ── MCP over stdio ── sup --mcp ── named pipe or socket ── running Sup
```

The running Sup owns the encrypted archive and the WhatsApp connection. A second process must open neither, so Sup is the host and `sup --mcp` only passes messages along. It opens no window, archive or connection.

| Part | Where |
| --- | --- |
| Tools, checks, pipe | [crates/sup-mcp](../crates/sup-mcp/src/lib.rs) |
| Requests from another thread, with their answers | [ask.rs](../crates/sup-engine/src/ask.rs) |
| Pipe access and process checks on Windows | [ipc.rs](../crates/sup-platform/src/ipc.rs) |
| Socket and file path checks on macOS | [socket.rs](../crates/sup-platform/src/mac/socket.rs), [files.rs](../crates/sup-platform/src/mac/files.rs) |
| Settings, lock, files, window | [mcp.rs](../crates/sup-ui/src/mcp.rs) |

Decisions:

- **A named pipe, not a TCP port.** Windows checks who opens it, so there is no token to leak and no browser can reach it. Its access list has one entry, the current Windows user. Remote clients are rejected. Sup claims the name first, so another program cannot share it. The bridge checks that the pipe's server runs as the same user before it sends anything.
- **A Unix domain socket on a Mac.** It is in `sup-mcp`, a folder only this user can open, in the per-user cache folder that macOS names. Sup refuses that folder if it is a link, belongs to someone else or lets others in. Both ends check that the other runs as the same user: Sup before it reads, the bridge before it sends. The name is a hash of the mode and the data folder.
- **A lock file decides who owns the socket.** Only its holder makes or removes the socket. A second Sup with the same data folder cannot take it over, and a socket left by a crash is replaced. Turning the server off or quitting Sup removes both files.
- **On a Mac, Sup compares its data folder with a file's folders by identity,** not by name. Case, accents, symlinks and `/System/Volumes/Data` paths do not hide it. Each step of a path, links included, is checked before macOS opens it.
- **Sup enforces everything.** The bridge is not trusted. The level, the lock and the limits are checked in the Sup process for every call, again before each engine request, and once more before a result leaves.
- **A small private protocol on the pipe.** One JSON object per line. The MCP library, [rmcp](https://github.com/modelcontextprotocol/rust-sdk), runs only in the bridge, so its code never sees the archive.
- **Both MCP eras.** The bridge speaks the 2026-07-28 revision and the older `initialize` handshake.
- **Sends use the normal queue,** with its pacing, retries and storage. A message queued offline goes out later, once.

While off there is no pipe or socket, thread or runtime. An engine update costs one atomic load. Turning the server off closes every connection.

## Limits

| Limit | Value |
| --- | --- |
| Messages sent | 10 at once, then one every 3 seconds |
| Different chats written to | 10 in 10 minutes |
| Other changes | 30 at once, then one a second |
| Programs connected | 8 |
| Calls at once, per program | 32 |
| Text of one message | 65,536 characters |
| File returned by `get_media` | 5 MB, up to 20 MB on request |
| Wait for new messages | 60 seconds |

The send and change limits cover all programs together, and a new connection does not reset them. Restarting Sup does.

### Measured

On December 24, 2026, on one Windows 11 PC, with a release build, the mock server and synthetic data. Each range covers two runs of the tests, one alone and one inside the full suite.

| What | Result |
| --- | --- |
| Read 20,000 messages in pages of 200 | 0.7 to 1.4 s |
| Search the same chat | 6 to 7 ms |
| 150 reads at once from 6 programs | 112 to 144 ms in all, slowest 107 to 130 ms |
| 30 searches at once through the bridge | 14 to 17 ms |
| Send through the bridge, until the mock server took it | 6 to 7 ms |
| Send 64,000 Arabic characters | 38 to 40 ms |
| New message until a waiting program hears of it | 2 to 3 ms |
| Turn the server off until programs are cut off | under 1 ms |
| Slowest read while 10 sends go out, with a test pace of 150 ms | 5 to 9 ms |

Two mock copies of each, hidden and idle for 30 seconds: off used 0.0 ms of CPU per second and no pipe, on used 0.5 ms, one more thread and about 0.5 MB. Windows counts CPU in steps of about 15.6 ms, so 0.5 ms is one step.

On December 24, 2026, on one Mac: Apple M5 Max, 36 GB, macOS 26, a release build, the mock server and synthetic data. One run of the full suite.

| What | Result |
| --- | --- |
| Read 20,000 messages in pages of 200 | 144 ms |
| Search the same chat | 1.2 ms |
| 150 reads at once from 6 programs | 24 ms in all, slowest 23 ms |
| 30 searches at once through the bridge | 3.7 ms |
| Send through the bridge, until the mock server took it | 1.5 ms |
| Send 64,000 Arabic characters | 8.4 ms |
| New message until a waiting program hears of it | 0.5 ms |
| Turn the server off until programs are cut off | 0.2 ms |
| Slowest read while 10 sends go out, with a test pace of 150 ms | 0.3 ms |

Idle CPU and memory with the server on have not been measured on a Mac.

A real account is slower to send, because WhatsApp answers over the network. That has not been measured.

## Activity list

Settings shows the last 50 calls and Sup keeps 200: time, program, tool and result. It never holds text, names or chat IDs. It is saved in the encrypted archive.

## Known limits

- Reads share the engine's thread with sends, so a read can wait for a send in progress. See the table above.
- `list_media` covers a chat's newest 5,000 files.
- On Windows, an update replaces `sup.exe`, so Sup asks running bridges to exit first. The assistant must reconnect. If an assistant restarts the bridge within that moment, the installer may ask to close it. Installing by hand while an assistant runs can hit the same.
- On a Mac, a running bridge keeps the old version after an update. It connects again when Sup opens. Restart the assistant if it says that Sup was updated.
- On a Mac, a bridge whose `SUP_DATA_DIR` names another folder says that Sup is not running. On Windows it says that the server is off.
- On a Mac, a disk image or backup that holds a copy of Sup's data folder counts as any other folder. The files in it are encrypted.
- macOS may ask whether Sup may read a folder such as Downloads the first time an assistant sends a file from it.
- An assistant cannot tell a person's edited message from the original. It sees the latest text and an `edited` mark.
