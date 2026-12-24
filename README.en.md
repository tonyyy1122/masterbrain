# masterbrain

[中文](README.md)

Your laptop is out of memory. Your other computers aren't. masterbrain sends builds and VMware tests to your own other computers, choosing one by free memory and CPU, and shows you how each is going. Ask for it in Claude Desktop or Claude Code.

> This is a trial version (0.4). Its automatic tests run on Windows, Mac and Linux, but nobody has yet used it from end to end on several real computers with VMware, so try it on something unimportant first. After 0.2 nothing has to be paired again; after 0.1 it does. See the [installation guide](docs/install.en.md#updating).

## What it does

- **Places work by memory.** Each computer is used up to 70% of its total memory and CPU unless you change it, counting the system, other programs and running VMs. A job that would go past that goes elsewhere or waits, and you see why for each computer.
- **Builds .NET.** Both `dotnet` and the MSBuild that older .NET Framework projects need. A project that only builds on Windows is never sent to a Mac.
- **Tests in a clean VMware VM.** Revert to a snapshot, copy files in, run, take a picture, turn off. Only VMs you marked for testing are touched.
- **One branch per task.** Several goals can go on at once without overwriting each other. When builds and tests pass, you press merge; on a conflict it stops.
- **Development elsewhere.** A Claude Code session on another computer can write the code, which is then built and tested.
- **Home and office together.** One program to install, no router settings and no account.
- **Update every computer with one press.** Each checks the signature itself, lets its work finish, and goes back to the old version if the new one does not work.
- **Set up the host with only a phone.** Scan a code with an authenticator app and take a picture there; at home, six digits make your laptop an owner device.

## Install

See the [installation guide](docs/install.en.md).

## Security

- Every computer has its own key. One that was never paired does not get a single request read.
- A pairing code works once, for 10 minutes, and you compare a number and agree on both computers.
- Joining by phone takes both the picture from the host and the digits on the phone. It closes after 10 wrong tries, and by itself once the first laptop is in.
- Traffic is encrypted from end to end. A relay learns which two computers talk and how much, not what.
- Nothing runs arbitrary commands. You approve each task's exact commands before its first run, and again after any change.
- Approvals are signed by your owner devices, and each computer checks that itself before it does anything.
- What a computer may do is ticked on that computer, and everything starts off.
- `.env` files, keys, certificates and database backups are not sent, and passwords in output are blanked.
- The page opens on the computer itself only; other web pages and people on the network cannot reach it.
- A computer can be removed at any time and is cut off at once.

Read about what this does not stop in [security](docs/security.en.md).

## Build from source

With Rust 1.91 or newer:

```
cargo build --release
cargo test
```

## Licence

[Apache License 2.0](LICENSE)
