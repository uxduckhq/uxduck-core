---
title: Managing UXDuck on your computers
search: Turn UXDuck features off or make them View only on a computer with a policy file
order: 21
group: Debug and integrate
summary: A policy file turns features off or View only for everyone on a computer, and says who to ask.
---

A policy file lets IT decide what UXDuck offers on a computer. Each feature in the [feature list](features.md) can be On, View only or Off. The file applies to everyone who uses UXDuck on that computer. It covers the app, the command line, plugins, the app's own agent and outside agents over MCP. UXDuck refuses what the file turns off, and no approval in the app grants it.

## Where the file goes

| System  | Path                                              |
| ------- | ------------------------------------------------- |
| macOS   | `/Library/Application Support/UXDuck/policy.json` |
| Windows | `%ProgramData%\UXDuck\policy.json`                |
| Linux   | `/etc/uxduck/policy.json`                         |

Put it there with the tools you already use to manage the computer, and let only administrators change it. UXDuck reads the file when it starts and whenever it changes. You don't need to restart UXDuck.

## What it says

```json
{
  "uxduck": "policy/1",
  "organization": "Acme Aerial",
  "contact": "ops@acme.example",
  "features": {
    "ai": "off",
    "parameters": "view"
  },
  "settings": {
    "share-conversations": "locked"
  }
}
```

- `uxduck` is the format's version, `policy/1`. It is required.
- `organization` and `contact` tell people who manages the computer and who to ask. Both are optional, and the app shows them wherever something is off. The spelling `organisation` works too.
- `features` gives a state, `on`, `view` or `off`, to a feature id such as `parameters` or to a group id such as `ai`, which covers every feature in the group. Where a feature is named twice, by itself and by its group, the stricter state applies. A feature the file does not name stays On.

- `settings` locks a setting off, by its id, with `"locked"`. People can change any setting the file does not name.

A feature that needs another feature gets the same limit as that feature. Turning off AI chat also turns off UXDuck's models and your own AI plan.

A key UXDuck does not know is an error, so a mistyped feature never leaves something on by accident.

`uxduck features` lists every feature and group id, and what this computer's file sets:

```sh
uxduck features
uxduck features --json
```

## Locked settings

These settings can be locked off. A locked setting is off for everyone on the computer, and nobody can turn it on there.

| Id                    | Setting                                 |
| --------------------- | --------------------------------------- |
| `usage-analytics`     | Usage analytics                         |
| `share-conversations` | Sharing chats with UXDuck               |
| `share-flight-data`   | Sharing flight data                     |
| `live-sharing`        | Live sharing from this computer         |
| `beta-releases`       | Beta releases                           |
| `place-search`        | Online place search, for every operator |

Locking live sharing also ends the computer's watch links. An organisation can lock the same settings for its people from its dashboard, and where both lock a setting, both are named.

## Check a file before you deploy it

```sh
uxduck policy check /etc/uxduck/policy.json
```

It says whether the file can be used and lists what it sets for each feature and setting. For a file it can't use, it names the line and column and what is wrong there, and exits with an error, so a deployment script can stop.

## What people see

A feature that is Off does not appear in the app. It is removed from the **+** menu, the command palette and its shortcuts, Settings and its search, Help and the Features page, and Get started. A View only feature shows information but can't change anything. For example, people can read parameter values but not edit them, and the Cockpit shows the vehicle's state without its commands.

If a saved layout has a tab for a feature that is off, the tab is hidden. It comes back in the same place if the feature is turned on again.

A link, a shortcut or an old notification that leads to a feature that is off says who turned it off, for example "Acme Aerial turned off Parameters on this computer. Ask ops@acme.example." **Settings › Account** shows **Managed by** with each feature that is not On and why, and **Settings › About** names the policy file in force. A locked setting's switch in Settings is off and can't be changed, and reads "Set by Acme Aerial. Ask ops@acme.example."

## The safety floor

No policy file reaches the safety floor: the vehicle's warnings and messages, notifications and approvals, spoken alarms, airspace alerts, every vehicle on the map and in Telemetry, Settings › Account, Help and About. Land, RTL, Brake or Loiter and Disarm stay for anyone whose Cockpit is On, and they reach a real vehicle even when Real vehicles is off.

## Changes while flying

A change that turns something on applies at once. A change that turns something off waits while any real vehicle is armed, and applies when the last one disarms. Until then a notification says the change is waiting. Simulated vehicles don't hold it back.

A new lock on a setting is a change that turns something off, so it waits the same way. Locking live sharing or turning Watch links off in flight ends this computer's watch links only after the last real vehicle disarms, so someone watching can continue until then. uxduck.com makes no new watch link meanwhile. Lifting a lock applies at once and leaves the setting off until someone turns it on.

## A file that can't be read

If the file exists but can't be read, or isn't a valid `policy/1` file, UXDuck fails closed. Every feature but the safety floor is off and every setting above is locked until the file is fixed, and a notification that stays names the file and the problem. Fix the file, or remove it, and UXDuck picks up the change.
