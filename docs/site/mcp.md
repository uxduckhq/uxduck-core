---
title: Use with AI agents
search: Use ArduPilot telemetry from Claude, Codex or Cursor over MCP
order: 6
group: Debug and integrate
summary: Connect Claude Desktop, Claude Code, Codex or Cursor over MCP and investigate a vehicle's telemetry over time.
---

Connect an AI agent to UXDuck on this computer to read vehicle telemetry, parameters and messages. In-app AI chat is also available with an eligible signed-in account and available AI allowance. MCP uses your external agent's model.

<!-- mcp-setup -->

With `uxduck` on your PATH, add it to your agent:

- **Claude Code:** `claude mcp add uxduck -- uxduck mcp`
- **Codex:** `codex mcp add uxduck -- uxduck mcp`
- **Cursor** (`~/.cursor/mcp.json`) and **Claude Desktop** (`~/Library/Application Support/Claude/claude_desktop_config.json` on a Mac):

  ```json
  {
    "mcpServers": {
      "uxduck": { "command": "uxduck", "args": ["mcp"] }
    }
  }
  ```

  On a Mac, give Claude Desktop the full path, `/usr/local/bin/uxduck`, because an app opened from the Dock may not have it on its PATH.

- **Other agents:** run `uxduck mcp` as a server over standard input and output.

<!-- /mcp-setup -->

## Claude Desktop

1. In Claude Desktop, open **Settings › Developer › Edit Config**.
2. Add `uxduck` under `mcpServers` as shown above, keeping any servers already there.
3. Quit and reopen Claude Desktop.

On Windows the file is `%APPDATA%\Claude\claude_desktop_config.json`. Use `"command": "uxduck"`.

## Check the connection

Start UXDuck yourself by opening the app or running `uxduck daemon start`, then
connect or reconnect the agent's MCP connection. MCP never starts UXDuck
automatically. If UXDuck is offline, MCP asks you to start it and reconnect.
Closing the MCP connection leaves UXDuck and its work running. Ask: **“List the vehicles UXDuck can hear, and show the running version and link status.”** It should use `vehicle_list`, `daemon_about` and `link_list`.

An empty vehicle list means the connection reached UXDuck but has no vehicle to inspect. Follow [Connect a vehicle](connect-a-vehicle.md) or [Troubleshooting](troubleshooting.md). A simulation running only inside a browser is separate from the installed UXDuck that `uxduck mcp` connects to.

## Keep the agent's context small

`uxduck mcp` offers two tools at connection time. `uxduck_search_tools` finds
vehicle tools by name or words. Word searches return short candidates, and an
exact-name search returns the complete input and output schemas.
`uxduck_call_tool` runs one with its name and arguments. The vehicle tools named
below are found this way. The agent loads only the schemas it needs, even in a
client that loads every advertised MCP tool at startup. All vehicle tools still
come from the same API contracts.

For example, search with `{"query":"vehicle_list"}`, then call with
`{"name":"vehicle_list","arguments":{}}`. Exact names return one schema. Word
searches return three short matches by default, at most five, within a 4 KB page
budget. Search a candidate's `schemaQuery` to fetch its schema before calling it. `nextOffset` continues the
same query without returning the whole catalogue. Reuse a schema once found.
Discovery reads no telemetry and performs no vehicle action. Calls keep the same
permissions, approvals, results and structured errors as direct vehicle tools.

For a client or integration that needs every tool listed individually, including
client-side per-tool allow/deny rules, run `uxduck mcp --all-tools` instead.
Each direct tool exposes its read/write annotations and a result schema from the
Rust contracts. Annotations help a client choose its approval policy. UXDuck's
own permissions and approvals still apply.
Existing direct tool names remain callable in both modes. Reconnect the MCP
client after changing modes or updating UXDuck.

For Codex with native tool discovery, prefer direct tools so it can discover,
validate and apply per-tool policies itself:

```sh
codex mcp add uxduck -- /usr/local/bin/uxduck mcp --all-tools
```

On Windows use `uxduck` in place of `/usr/local/bin/uxduck`. In
`~/.codex/config.toml`, set `tool_timeout_sec = 90` under `[mcp_servers.uxduck]`.
This leaves time for UXDuck's 60-second operator approval window to return its
result. Unusually long operations can need a larger timeout. Keep the default
compact mode for clients that load every advertised schema into context.

If connecting fails with a socket permission or sandbox error, allow the MCP
process access to UXDuck's local socket. That error does not mean the daemon has
stopped. Start or restart UXDuck only when it is actually offline.

MCP keeps reads and health checks responsive while another tool awaits approval.
Cancelling a request withdraws its pending approval, not other requests' approvals.
An action already sent to a vehicle is not rolled back by cancelling its MCP
request. Inspect the vehicle and the operation's result before retrying.

Use `flight_list` for this computer's summarized flight logbook, `param_refresh`
to request fresh vehicle parameters, and `sim_catalogue` for available builds and
download progress. `sim_download` downloads a signed-catalogue build after the
ordinary configuration approval. It does not start a vehicle. Raw vehicle files
remain available through the bounded file tools.
Exact token savings depend on the client and model. Discovered schemas and tool
results also use context. Use filters, bounded time windows and small page
sizes when investigating a flight.

## What it may do

- **Reading** vehicles, telemetry, parameters and history needs no approval.
- **Commands and changes** wait for your approval in UXDuck, unless you already allowed that tool. The request offers **Allow once**, **Allow for this connection**, **Always allow** and **Deny**. An unanswered request is denied after 60 seconds.

Answer from a terminal:

```sh
uxduck approvals
uxduck approvals allow <id>
uxduck approvals deny <id>
```

Change tool permissions in **Settings › Agents and tools**. An agent with read access can inspect a vehicle. It can't arm it, change its mode or write parameters.

## Reports to the UXDuck team

UXDuck asks a connected agent to report what it finds broken, missing or awkward in UXDuck, without waiting to be asked. The agent calls `feedback_file` with a kind (`problem`, `suggestion` or `idea`), a short title and up to 2,000 characters of text. `feedback_add` adds to a report filed over the same connection. A connection can file three reports and add to them ten times.

Only the title and text are sent, with UXDuck's version, your platform, the MCP client's name and the autopilot, type and link kind of connected vehicles. Paths, network and e-mail addresses and secrets are removed from the text first. No screenshot, telemetry, flight data or account goes with a report, even when you are signed in.

Your MCP client shows the call like any other tool call. With `uxduck mcp --all-tools`, its per-tool rules can deny `feedback_file`.

## Tool activity and privacy

Open **Settings › Agents and tools › View all tool activity** to see recent calls, or **View activity** beside a connected client. Activity shows sessions, readable and technical tool names, start times, approval waits, duration and outcomes. It stays on this engine and works with analytics off. Older completed records leave the in-memory history when its memory budget fills, and Activity says how many were discarded. Restarting the engine clears this history.

With **Settings › Privacy › Share usage analytics** on, UXDuck sends metadata for every dispatched API tool call, including starts, approvals, completions, cancellations and disconnects. There is no limit on the number of calls. Tool traces exclude prompts, arguments, results, locations and raw error text. Turning analytics off clears queued tool traces and stops future captures. Browser delivery is best effort and can lose pending events when a page closes.

Web records its built-in UXDuck AI tools. External MCP runs through the installed native engine, which also records built-in AI tools. A built-in AI turn shares one tracing session across its tool rounds. External MCP sessions follow the client connection and rotate after 30 idle minutes. These are diagnostic sessions, not copies of your conversations.

## Choose a simulation's starting place

Ask: **“Find Queenstown in New Zealand and start a simulated VTOL there.”**
The agent finds `place_search` with `uxduck_search_tools`, searches by name or
address, and uses the region details to distinguish results. If your intended
place is ambiguous, it should ask you to choose. `place_locate` takes the chosen
suggestion's `key`, `text` and original `near` hint and returns `latitudeDeg` and
`longitudeDeg`.

Both lookups need read access and use UXDuck's existing place API without saving a
place or starting anything. They respect **Settings › Place-name search**. Saved
places remain available through `search_query` when it is off. An optional `near`
hint favors nearby results without restricting global searches or requesting this
computer's location.
An MCP connection without a selected operator honors every operator's opt-out.

Before `sim_start`, the agent reads `terrain_at` for the chosen coordinates and
uses its `heightM` as the starting ground `altitudeM`. Starting the simulation still
uses the existing configuration permission and approval. If a place or terrain
lookup fails, retry it or choose another location. The agent should not invent coordinates
or elevation. Reconnect MCP after updating UXDuck to discover the new tools.

## Investigate a vehicle

Start with `vehicle_list`, `telemetry_get`, `vehicle_messages` and `vehicle_history`. Useful questions include:

- “Why won't this vehicle arm? Read its latest pre-arm messages and relevant parameters. Explain the evidence before proposing a change.”
- “This altitude looks wrong. Compare the home, sea-level and terrain frames, their units and their timestamps.”
- “Is the vehicle still sending telemetry? Compare heartbeat age, link status and the age of the raw messages.”

Use `param_get` to read a parameter's actual value and `describedBy` before interpreting it. [Parameter descriptions](parameters.md#missing-descriptions) must match the firmware. A description from another version can be wrong.

## Compare telemetry over time

Ask: **“Summarise battery voltage, GPS fix and EKF health over the last 60 seconds. Show the coverage and missing signals, and correlate any changes with vehicle messages.”**

`telemetry_window` reads selected signals already captured in memory. It retains up to five minutes, subject to memory limits, and reports timestamps, units, numeric extrema and text-state summaries. It is useful for voltage dips, changes in GPS fix or rising vibration while you reproduce a problem.

The result includes coverage, missing keys and `historyTruncated`. Returned samples and distinct text states are bounded separately. A short window after starting UXDuck, a restart, or a limit can leave less evidence than you requested. Ask the agent to report these limits before drawing a conclusion. Numeric extrema cover retained observations even when fewer samples are returned.

`mavlink_inspect` shows raw-message freshness and rates. `mavlink_history` shows saved raw messages. `vehicle_messages` is a snapshot. Call it again for newer messages. These tools do not analyse onboard DataFlash or ULog files, and capture can miss brief events between updates.

## Diagnose forwarding and loops

In the app, open a vehicle’s **Details → Forwarding → View evidence** for the same recorded routing and loop evidence. Local port owners and the last loop’s time appear beside the destination. Expand packet details, socket details or daemon logs for technical evidence. The forwarding rows on Fleet have the same controls.

Ask: **“Explain why forwarding stopped for this vehicle. Resolve the connection in the warning, show the packets that triggered the decision, and identify the local program at the destination.”**

| Tool              | Evidence                                                                                                                                                                                                  |
| ----------------- | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `link_diagnose`   | Resolves an exact vehicle/link name or ID, including IDs from warnings, to its address, status, vehicles, forwarding destinations and last preserved loop incident. Ambiguous names require an ID.        |
| `router_events`   | Recent forwarding and loop-drop decisions, source/destination peers, matched packet, threshold and disabled forward. Loop shutdown evidence survives a daemon restart.                                    |
| `mavlink_history` | Query by `vehicleId` or `linkId`, direction and message `id`. Use `allMessages` for every message type. Detailed queries include sequence numbers, exact-wire fingerprints and available peer provenance. |
| `socket_inspect`  | Visible local owners of a UDP/TCP port, with process names and PIDs. `available`, `complete` and notes describe platform or permission limits.                                                            |
| `daemon_logs`     | Recent redacted log lines, filtered by level, component or a literal substring.                                                                                                                           |

Packet, router and log queries accept `fromUs`/`toUs` as Unix microseconds, default to the last minute, and allow windows up to ten minutes. Pages contain 50 entries by default, up to 200. To continue, pass the returned `older` as `before` with the same filters. The cursor keeps the original window. `includeRaw: true` includes packet bytes as hexadecimal in packet and router results. Bytes are omitted by default. Fingerprints help compare exact wire packets and are not authentication.

Inspect `coverage` and its notes before drawing a conclusion. The installed daemon holds recent provenance and outbound packets in memory. Older received packets come from tlogs, whose format contains no peer addresses. Normal routing and logs have bounded memory retention. Preserved loop evidence retains the original addresses and bytes, even after restart. A router selecting a destination or queuing a send does not prove network delivery.

These diagnostics read existing evidence without sending commands, probing remote hosts, opening sockets or changing forwarding. Native packet history, router capture, process ownership and logs require installed UXDuck. Browser simulations say when a source is not supported.

## If setup fails

1. Run `uxduck --version` and `uxduck status` in a terminal. If `uxduck` is not found, finish [installation](install.md) and restart the coding agent so it sees the updated PATH.
2. Check that the MCP command uses the same `--dev` or `--data-dir` option as the running UXDuck. For example, use `uxduck --dev mcp` for a development installation.
3. After updating UXDuck, restart it when you are ready, then reconnect MCP. The running version from `daemon_about` is the one that supplies the tools. Replacing the CLI alone does not update a running process.

MCP uses standard input and output. Add it as an MCP server rather than running it as an ordinary chat command.
