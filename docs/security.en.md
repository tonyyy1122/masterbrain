# Security

masterbrain runs programs on your other computers, so be clear about what it stops and what it does not.

## Who may do what

| | Host | Owner device | Other computer |
|---|---|---|---|
| See progress, cancel | yes | yes | yes |
| Send approved tasks | yes | yes | yes, unless set to only work |
| Approve tasks | yes | yes | no |
| Add and remove computers | yes | yes | no |

There can be several owner devices, each with its own key and removable by itself. The host is always an owner, so one is always left.

## What it does not stop

- **The project's own code.** Approving “build this project” lets its build scripts and tests run on that computer. Approve only your own projects. To be safer, run masterbrain under a Windows account with few rights and put risky steps in a test VM.
- **Anyone, or any AI, that can run commands on an owner device.** It can do what you can. The tools given to Claude cannot approve, pair or merge, but letting Claude Code run any command without asking takes that protection away.
- **A lost owner device.** Remove it at once from the host or another owner device, and keep disks encrypted on computers you carry.
- **What an AI is shown.** When Claude checks progress it sees error summaries and the latest line of output, which go to Anthropic. Full logs and screenshots stay on your computers unless you have it fetch and open them. Passwords are blanked where they are recognised, but do not let programs print real ones.

## Claude Code sessions on other computers

- They can read and edit the task's files only. They cannot run commands or use the network, and do not load the project's hooks or MCP settings.
- Changes they make to `.claude`, `.mcp.json`, git hooks and `masterbrain.toml` are not taken.
- Turns, time and the number at once are limited.
- They use the Claude account signed in on that computer.

## Where keys and passwords are kept

- Windows: sealed with the system's data protection (DPAPI), for the same Windows account only.
- Mac and Linux: in files that only your account can read; not in the keychain yet.
- VM passwords stay on their computer and are never sent to the host. VMware's `vmrun` takes them on its command line, where other programs on that computer may see them, so use a password made for testing.

## Log

`audit.log` on the host records who paired, approved and sent what, where it ran and how it ended. See it with `masterbrain audit`.

## Reporting a problem

Please open an issue saying that you have a security problem to discuss in private, without the details.
