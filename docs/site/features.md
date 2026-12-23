---
title: Feature list
search: UXDuck's features, what each covers and what View only means
order: 20
group: Debug and integrate
summary: Every feature, what it covers, what it needs and what View only means.
---

Each part of UXDuck belongs to one of these features or to the core. A feature is On, View only or Off. View only keeps what a feature shows and none of what it changes. A feature that needs another is held as far as that one is: Off while it is Off, and View only while it is View only.

The core is never turned off: the vehicle's warnings and messages, notifications and approvals, spoken alarms, airspace alerts, every vehicle on the map and in Telemetry, Land, RTL, Brake or Loiter and Disarm for anyone whose Cockpit is On, Settings › Account, Help and About.

A computer's policy file can turn features off or make them View only. `uxduck features` shows what this computer's file holds, and Managing UXDuck on your computers says how to write one.

This page is generated from the same list a terminal prints:

```sh
uxduck features
uxduck features --json
```

## AI

| Feature | What it covers | Needs | View only |
| --- | --- | --- | --- |
| AI chat (`ai-chat`) | The agent in the app: the AI tab and its chats, Ask the AI in the palette, on vehicles and on places, and its suggestions. |  | Past chats can be read, and nothing new is sent. |
| UXDuck's models (`ai-hosted`) | UXDuck's own models, on the account's credits. | `ai-chat` |  |
| Your own AI plan (`ai-own-plan`) | A person's own Claude or Codex sign-in, run on this computer. | `ai-chat` |  |
| Outside agents (`ai-mcp`) | Outside agents through `uxduck mcp` and the socket. |  | Read tools only. |
| Voice (`voice`) | Dictation and Talk, which send audio to a provider. Spoken alarms are core. |  |  |

## Cloud and sharing

| Feature | What it covers | Needs | View only |
| --- | --- | --- | --- |
| Sync (`sync`) | Operators, settings, chats and the logbook synced to the account. |  |  |
| Flights in the account (`cloud-logbook`) | Flights and recordings kept in the account. |  | Kept ones open, and nothing new is uploaded. |
| Watch links (`watch-links`) | Watch links, which show this computer's vehicles live in a browser. |  |  |
| Sharing (`sharing`) | Sharing flights and operations with other people. |  | What others share opens, and nothing is shared. |
| Feedback (`feedback`) | Feedback reports and the diagnostics sent with them. |  |  |
| Online search (`online-search`) | Place and Google search, sent to a provider. |  |  |

## Vehicle configuration

| Feature | What it covers | Needs | View only |
| --- | --- | --- | --- |
| Parameters (`parameters`) | Parameters and saved parameter sets. |  | Values, and no writes. |
| Tuning (`tuning`) | The Tuning tab. | `parameters` | Values and graphs, and no writes. |
| Vehicle setup (`vehicle-setup`) | Setup's rows and calibrations. |  | Each row's state, and no changes. |
| Vehicle files (`vehicle-files`) | Files on the vehicle over MAVLink FTP, and its scripts. |  | Listing and downloading. |
| Firmware (`firmware`) | Installing firmware. |  |  |
| Companion computers (`companion-computers`) | Companion computers, set up over SSH, and a terminal on them. |  | Their health. |
| MAVLink inspector (`inspector`) | The MAVLink inspector. |  |  |

## Flight

| Feature | What it covers | Needs | View only |
| --- | --- | --- | --- |
| Cockpit (`cockpit`) | Commanding vehicles: arming, modes, take-off, Go to and the Cockpit's other actions. |  | The Cockpit's state, and no commands. |
| Controllers (`controllers`) | Flying with a controller or the keyboard. | `cockpit` |  |
| Missions (`missions`) | Plans and missions: editing, uploading and going to a step. |  | Plans and the vehicle's mission, and no changes. |
| Real vehicles (`real-vehicles`) | Real vehicles. Off adds simulator links only and sends no command to a vehicle that is not simulated. |  |  |
| Simulation (`simulation`) | Simulations and Practice. |  |  |

## Extending and wiring

| Feature | What it covers | Needs | View only |
| --- | --- | --- | --- |
| Plugins (`plugins`) | Installing, changing and running plugins. |  | Installed ones run, and none is added or changed. |
| Links (`links`) | Adding and changing links, and forwarding to another ground station. |  | Seeing them. |

## This computer

| Feature | What it covers | Needs | View only |
| --- | --- | --- | --- |
| Operators (`operators`) | Adding, renaming, removing and switching operators. |  | Switching between the operators already there. |
| Logbook (`logbook`) | The Logbook. |  | Entries open, and none is deleted or renamed. |
