//! Shell 和在线控制台共用命令索引；帮助不读取运行根或部署状态。
use super::invalid;
use std::io;

#[derive(Clone, Copy, PartialEq)]
enum Scope {
    Shell,
    Both,
    Console,
}
use Scope::*;

struct Topic {
    name: &'static str,
    scope: Scope,
    summary: &'static str,
    usage: &'static [&'static str],
    detail: &'static str,
}

const TOPICS: &[Topic] = &[
    Topic {
        name: "help",
        scope: Both,
        summary: "List commands or explain one command",
        usage: &["help [COMMAND]"],
        detail: "In the shell, -h and --help also work after tenon or a command name.",
    },
    Topic {
        name: "--version",
        scope: Shell,
        summary: "Print the host version",
        usage: &["--version"],
        detail: "Use tenon --version without --root. This is not a package version.",
    },
    Topic {
        name: "init",
        scope: Shell,
        summary: "Initialize an empty runtime root",
        usage: &["init"],
        detail: "Creates tenon.toml, managed directories and deployment state. The last directory\nmay be missing; its parent must exist. Never reinitializes an existing instance.",
    },
    Topic {
        name: "status",
        scope: Both,
        summary: "Show deployment or running module status",
        usage: &["status [--verbose]"],
        detail: concat!(
            "Shell: installed versions, sources, integrity, permissions and pending upgrades.\n",
            "Console: live versions, readiness and faults. Enabled does not mean Ready.\n",
            "Check waiting modules for missing providers, version mismatches, missing grants\n",
            "on either side or dependency cycles.\n",
            "  --verbose      Show service declarations and grants. In the console, include\n",
            "                 fault details and the last shutdown result, even if Graceful."
        ),
    },
    Topic {
        name: "inspect",
        scope: Shell,
        summary: "Inspect a candidate without installing it",
        usage: &["inspect DIR", "inspect --git URL [--ref REF]"],
        detail: "Check identity, entry points, service declarations and delivery fingerprint.\nDoes not execute package code or establish trust in the publisher.",
    },
    Topic {
        name: "install",
        scope: Both,
        summary: "Install a new package",
        usage: &[
            "install DIR [OPTIONS]",
            "install --git URL [--ref REF] [OPTIONS]",
        ],
        detail: "  --enable       Enable new modules (scheduled immediately in the console).\n  --grant-all    Grant both directions for compatible services involving new\n                 modules once. May also connect existing peers. Review the plan.\nBy default modules are disabled and receive no permissions. Offline installation\nnever runs module code. Service grants do not replace application user permissions.",
    },
    Topic {
        name: "outdated",
        scope: Shell,
        summary: "Compare installed contents with their sources",
        usage: &["outdated [PACKAGE]"],
        detail: "Pass a package ID for detailed declarations and the candidate fingerprint.\nChanged content need not have a higher version. This does not install anything.",
    },
    Topic {
        name: "upgrade",
        scope: Both,
        summary: "Replace a package and verify enabled targets",
        usage: &[
            "upgrade PACKAGE [OPTIONS]",
            "upgrade DIR [OPTIONS]",
            "upgrade --git URL [--ref REF] [OPTIONS]",
        ],
        detail: concat!(
            "PACKAGE uses the recorded source. DIR or --git replaces the source; use ./demo.calc\n",
            "for a directory named demo.calc. Same-version and downgrade allowed.\n",
            "Console: only the package is replaced; the host keeps running.\n\n",
            "For the same module and service, a provide grant carries over if the set of\n",
            "major versions is unchanged. A consume grant carries over if the required major\n",
            "version is unchanged. Minor versions can rise or fall; optional and required\n",
            "can switch. Missing grants are not restored automatically.\n\n",
            "  --grant MODULE provide|consume SERVICE\n",
            "                 Target a new or changed declaration or its compatible peer.\n",
            "                 Repeat for distinct module/direction/service triples only.\n",
            "                 For unrelated grants or unchanged packages, use grant instead.\n",
            "  --grant-all    Grant both ends of all compatible matches involving such\n",
            "                 changes, including optional services and disabled modules.\n",
            "                 Not a blanket regrant. Cannot be combined with --grant.\n\n",
            "Review new connections, including those enabled by existing grants. For missing\n",
            "required grants, approve a single proposal or choose one by number. A grant can\n",
            "connect multiple peers. Tenon rechecks dependencies before final approval of\n",
            "the same snapshot. No option allows new permanent dependency failures.\n",
            "--yes approves the plan only. It does not grant permissions.\n",
            "Approval also confirms storage compatibility. Back up first. Verification may\n",
            "run modules and change data. On failure check status. Before the switch, the old\n",
            "deployment remains active. After it, verification may be pending or cleanup may\n",
            "have failed. Rollback is not automatic."
        ),
    },
    Topic {
        name: "recover",
        scope: Shell,
        summary: "Retry pending upgrade verification",
        usage: &["recover [--inherit-proxy]"],
        detail: "Repair the problem first. Retries the selected version and stops afterwards.\nDoes not fetch a package, switch back or restore data.",
    },
    Topic {
        name: "uninstall",
        scope: Both,
        summary: "Remove a package, keeping configuration and data",
        usage: &["uninstall PACKAGE [--cascade]"],
        detail: "Removes the program and its deployment policies, not data, config or cache.\n--cascade accepts blocked dependents; it does not uninstall them.",
    },
    Topic {
        name: "grant",
        scope: Both,
        summary: "Allow a declared service direction",
        usage: &[
            "grant MODULE provide SERVICE",
            "grant MODULE consume SERVICE",
        ],
        detail: "Grant both ends for a compatible provider and consumer. A grant covers a\nservice direction, not a specific peer. It does not enable a module.",
    },
    Topic {
        name: "revoke",
        scope: Both,
        summary: "Withdraw a service permission",
        usage: &[
            "revoke MODULE provide SERVICE",
            "revoke MODULE consume SERVICE",
        ],
        detail: "Revocation may leave dependent modules waiting. It does not recall delivered data.",
    },
    Topic {
        name: "set-requires",
        scope: Shell,
        summary: "Replace a module's additional requirements",
        usage: &["set-requires MODULE FILE"],
        detail: "Read a trusted TOML file. Additional services are optional and need separate\ngrants. Use additional_requires = [] to clear the list. Changing a version or\nremoving a requirement revokes its consumption permission.",
    },
    Topic {
        name: "enable",
        scope: Both,
        summary: "Enable a module",
        usage: &["enable MODULE"],
        detail: "Save the intent to run. In the console also schedule startup. Missing required\nservices leave the module waiting; check status for readiness.",
    },
    Topic {
        name: "disable",
        scope: Both,
        summary: "Disable a module",
        usage: &["disable MODULE [--cascade]"],
        detail: "--cascade accepts interruption of dependent modules without disabling them.",
    },
    Topic {
        name: "run",
        scope: Shell,
        summary: "Start the host in the foreground",
        usage: &["run [--inherit-proxy]"],
        detail: "Keeps the root locked. Type help, status or stop in this terminal. Closing\nstandard input stops console input, not the host. SIGINT and SIGTERM request shutdown.",
    },
    Topic {
        name: "restart",
        scope: Console,
        summary: "Restart one enabled module in the running host",
        usage: &["restart MODULE [--cascade]"],
        detail: "Drain and restart with fresh configuration. Check status for readiness.\n--cascade accepts temporary interruption of required dependents.",
    },
    Topic {
        name: "stop",
        scope: Console,
        summary: "Shut down the host cleanly",
        usage: &["stop"],
        detail: "Type stop in the running host's console. Enabled modules stay enabled.",
    },
];

#[derive(Clone, Copy, PartialEq)]
enum View {
    Offline,
    Online,
    Pending,
}

fn show(command: Option<&str>, view: View) -> io::Result<()> {
    let visible = TOPICS.iter().filter(|t| match view {
        View::Offline => true,
        View::Online => t.scope != Shell,
        View::Pending => matches!(t.name, "help" | "status" | "stop"),
    });
    if let Some(name) = command {
        let topic = visible
            .into_iter()
            .find(|t| t.name == name)
            .ok_or(invalid("unknown or unavailable help topic"))?;
        let prefix = if view != View::Offline || topic.scope == Console {
            ""
        } else if matches!(name, "help" | "--version") {
            "tenon "
        } else {
            "tenon [--root DIR] "
        };
        for usage in topic.usage {
            println!("Usage: {prefix}{usage}");
        }
        println!("\n{}", topic.detail);
        if matches!(name, "inspect" | "install" | "upgrade") {
            println!("\n  --ref REF      Git branch, tag or full commit ID (default: HEAD).");
        }
        if matches!(name, "install" | "upgrade") {
            println!(
                "  --yes          Approve without prompting. Required without an interactive TTY.\n  --expected-fingerprint FP\n                 Require a specific sha256-v1: digest. The approved snapshot is\n                 always fingerprinted. Press Enter to cancel at the prompt."
            );
        }
        if name == "upgrade" && view == View::Online {
            println!(
                "  --cascade      Accept temporary interruption of required dependents. With\n                 --yes, this flag is required if they would be interrupted.\n                 Otherwise you can confirm the interruption without fetching\n                 again. The host keeps the proxy policy of the current run."
            );
        } else if matches!(name, "run" | "upgrade" | "recover") {
            println!(
                "  --inherit-proxy  Pass HTTP_PROXY, HTTPS_PROXY, ALL_PROXY, NO_PROXY and their\n                   lowercase forms to all modules started by this invocation.\n                   Proxy addresses may include credentials."
            );
        }
        let example = match name {
            "init" => Some("init"),
            "inspect" => Some("inspect ./calc"),
            "install" => Some("install ./calc --grant-all --enable"),
            "upgrade" => Some("upgrade demo.calc --grant demo.calc.client consume demo.arithmetic"),
            "grant" => Some("grant demo.calc.engine provide demo.arithmetic"),
            "revoke" => Some("revoke demo.calc.engine provide demo.arithmetic"),
            "enable" => Some("enable demo.calc.engine"),
            "disable" => Some("disable demo.calc.engine"),
            "uninstall" => Some("uninstall demo.calc"),
            _ => None,
        };
        if let Some(command) = example {
            let prefix = if view == View::Offline { "tenon " } else { "" };
            println!("\nExample: {prefix}{command}");
        }
        return Ok(());
    }
    if view == View::Offline {
        println!(
            "Usage: tenon [--root DIR] COMMAND\n       tenon help [COMMAND] | tenon --version\n\nRoot defaults to the current directory. Stop the host before offline commands.\nHelp and version do not open a root.\n"
        );
    } else {
        if view == View::Pending {
            println!("Upgrade pending; management is restricted.");
        }
        println!("Live console: type a command without the tenon prefix.\n");
    }
    for t in visible {
        let marker = match (view, t.scope) {
            (View::Offline, Both) => " [also in console]",
            (View::Offline, Console) => " [console only]",
            _ => "",
        };
        println!("  {:<14} {}{marker}", t.name, t.summary);
    }
    if view == View::Offline {
        println!("\nUse tenon help COMMAND for options, e.g. tenon help install.");
    }
    Ok(())
}

pub fn shell(command: Option<&str>) -> io::Result<()> {
    show(command, View::Offline)
}

pub(super) fn console(command: Option<&str>, pending: bool) -> io::Result<()> {
    show(command, if pending { View::Pending } else { View::Online })
}
