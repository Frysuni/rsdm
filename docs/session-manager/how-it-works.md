---
description: Follow Session Manager from login and compositor readiness through application shutdown and PAM cleanup.
---

# How Session Manager works

Session Manager starts with a graphical login and keeps the desktop available while applications finish. `rsdm session status` shows what RSDM can control for the current login.

## Login and readiness

1. DM opens the PAM session after authentication and passes the desktop entry's original command to Session Manager. From a virtual terminal, `rsdm session start` runs the same lifecycle around a command.
2. The per-user coordinator binds its records and control requests to one logind login and one generation. A managed session starts its compositor in a dedicated systemd service. Native providers such as `niri-session`, GNOME and Plasma start through their own wrapper. `rsdm session attach` joins a desktop that is already running in partial mode.
3. The compositor publishes working display endpoints. Managed WMs can use `rsdm session finalize`, which can also export selected variables. An owned managed session starts the graphical and XDG autostart targets after readiness. Native providers control their own targets. An attached coordinator keeps the environment it needs for newly registered apps private.

A missing compositor or native logout proof can turn a running coordinator's scope from `full` to `partial`. Optional app-closing protocols are reported separately. See [readiness and recovery](../reference/session-lifecycle.md#readiness-and-recovery).

## Which applications participate

- `rsdm app` registers a launch in its own transient user service. Session Manager holds that unit's systemd invocation and follows its process group. It can follow the original process into a separately verified scope. It checks ownership again before closing a window, sending a signal or stopping a service.
- At coordinated shutdown, Session Manager can include an independent graphical user service. It looks for an open window on a verified compositor that matches the main process of an `app-*.service`. The service must have restart disabled, be attributable to the current login, and expose an enabled, authenticated D-Bus Quit action. RSDM requests Quit without taking ownership of the service or sending it signals.
- An app that already runs elsewhere keeps its original owner when a launcher forwards to it. Other user units remain under systemd or the desktop that launched them.

::: details What identifies an application
RSDM verifies the kernel process handle, systemd invocation and cgroup. Window titles, app IDs and executable names alone cannot establish ownership. Automatic inclusion of independent services requires a single logind login for the user. In a shared or ambiguous session, apps launched through `rsdm app` can still be tracked through their own registrations.
:::

## How applications close

For a generic `auto` launch, RSDM uses the first available method in this order:

| Order | Request |
| --- | --- |
| 1 | Run the configured quit command in the app's recorded environment |
| 2 | Ask an authenticated XSMP client to save and exit |
| 3 | Activate the running app's enabled, parameterless D-Bus `quit` action |
| 4 | Ask the verified compositor to close the app's windows |
| 5 | Send `WM_DELETE_WINDOW` to verified local X11 clients over XWayland |
| 6 | Send `SIGTERM` to the verified app group by default |

RSDM closes one verified window at a time and handles children with windows before their launcher. A new window during close, such as a save dialog, pauses the next close. Answer it in the app. Multiple apps can prepare at the same time. The normal 30-second timeout is the most each registered app gets to finish its graceful path. A confirmed exit advances preparation immediately.

::: details Dispatch, policy and recovery
A window disappearing or an IPC reply alone is insufficient to finish preparation. RSDM observes the owned processes. A durable dispatch record prevents a second quit request if RSDM loses the reply or is interrupted. A proven unsent request lets it try the next method. For a registered app, `force` can send group TERM and then KILL after the graceful budget. `--on-timeout cancel` lets the operation return to the desktop while cancellation remains available. An included independent service only receives its D-Bus action. An app's enabled methods depend on its toolkit, display backend and verified ownership.
:::

GNOME and Plasma usually let their own verified session manager handle ordinary apps, including native prompts. Explicit TERM and quit-command launches can run before delegation. See the [backend reference](../reference/session-backends.md).

## Logout and power

`rsdm session stop` starts preparation while the compositor is alive. The coordinator stops accepting app launches and finishes accepted ones before preparing them. After preparation, an owned session stops its graphical services and compositor. A partial coordinator without verified native logout can return `prepared` and leave its desktop running. The login owner closes PAM when the graphical session ends.

`rsdm power reboot` and `rsdm power poweroff` also involve logind authorization and inhibitors, or a verified native desktop request. A power request that originates elsewhere can give RSDM a shorter cleanup deadline through logind. Suspend and hibernate keep the graphical session. `rsdm session cancel` can stop cancellable preparation before teardown commits.

## How to read the result

`rsdm session status` shows the provider, phase, capabilities, app quit methods and available reasons for waiting. The interactive power monitor adds elapsed time, systemd jobs and active inhibitors.

| App result | What RSDM observed |
| --- | --- |
| `clean` | Owned processes exited and systemd confirms a successful result for the invocation |
| `failed` | Systemd confirms a non-zero exit or unexpected signal |
| `exited` | Owned processes exited, but a reliable exit code was unavailable |
| `forced` | RSDM had to escalate to make the app exit |
| `cancelled` | Preparation was cancelled while the session could continue |
| `unknown` | RSDM could not verify the outcome |

A validated live change to `[session_manager] enabled = false` detaches coordination and leaves the existing desktop running. A fresh login starts a new generation after re-enabling it. See the [Session Manager guide](../session-manager.md), [lifecycle reference](../reference/session-lifecycle.md) and [troubleshooting](../troubleshooting.md).
