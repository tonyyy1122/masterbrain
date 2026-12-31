# Security

masterbrain runs programs on your other computers, so be clear about what it stops and what it does not.

This page comes from the author's own review. It is not an independent audit.

## Who may do what

| | Control computer | Work computer that may send work too | Work computer |
|---|---|---|---|
| Approve tasks, add and remove computers | yes | no | no |
| Set up other computers that allow it | yes | no | no |
| Open the screen of other computers that allow it | yes | no | no |
| Send approved tasks | yes | yes | no |
| See all progress and results, cancel | yes | yes | only its own jobs |

- A new computer is a work computer at first. Whether it may send work too is up to you.
- The host can do work itself, once you tick what it may do, as for any other computer.
- The host starts as a control computer. Once there is another one, you can take approving away from the host under **Computers**, and it is best to do so.
- A host without the right to approve cannot send work. Whether it goes on building and testing is up to you; see **A host that works but may not approve** below.
- One control computer always stays. If all of them are lost, nobody can approve, and you have to set up and pair again.

## What each computer checks for itself

The host only passes things on and hands them out. Before a computer does any work it checks these signatures itself, and does nothing if one is missing:

1. **Approval:** a control computer approved exactly this task, and has not taken that back.
2. **Sender:** the computer that sent the work is still on the list and may send work.
3. **Files:** the files are the very ones that were signed when the work was sent.
4. **Time:** it was sent less than 7 days ago.
5. **The step before:** its result is signed by a computer that may do work, and holds only files that were approved as outputs. If a host that may not approve did it, no other computer goes on with it.
6. **The place:** this is the computer, system or VM that the approval names.
7. **Its own settings:** this computer allows this kind of work. You ticked that on it, or let a control computer set it up.

When you fetch results or merge, your computer checks signatures too, and does not rely on the host saying that everything passed.

## Setting up others from a control computer

Each computer decides for itself what it may be used for. On its own page you can tick **A control computer may set this one up**, and need not walk over to it again. A new computer asks when it joins, with the tick already there. On computers that come from version 0.4 it is off until you tick it on them once.

- **What can be changed:** which work it does, how much of its memory and processor may be used, which disk the work goes on, and installing build tools that it lacks. The disk has to be one that the computer lists itself; no folder can be named.
- **Only four tools can be installed:** the .NET SDK, Node.js, Claude Code and Visual Studio Build Tools. The list is part of the program. A control computer can only name one of them, and cannot give an address or a command. The computer itself fetches it from the maker's site. On Windows, Microsoft's installers have to carry its signature before they are run; they then fetch the rest themselves. Node.js has to match the hash that its makers publish. For Claude Code, and for .NET on Mac and Linux, it is the maker's own install script, protected by the encrypted connection. A tool that is already there is not installed again. Only the last one needs an administrator, and Windows asks the person at that computer. masterbrain does not get round that.
- **What cannot be changed from afar:** the tick itself, and anything that takes a password, such as marking a test VM.
- **How it is checked:** a control computer signs each change and names the computer it is for. That computer checks the signature, that it is meant, and the order, and takes nothing older than 7 days or from before it was paired. The host only passes it on. It can hold a change back, but not make one up or bring an old one back.
- **Whether it arrived:** the computer signs that itself, so the host cannot answer for it. What a computer's settings are at the moment is shown as the host tells it, so what is sent is only what you change, together with your last change if that has not arrived yet.
- **The price:** with this on, whoever gets hold of a control computer can allow builds here and approve a task of their own, and so run programs on this computer. Leave it off where something important is kept.

## Files from one computer to another

The two computers send files straight to each other, encrypted all the way. Where they cannot reach each other directly, a relay passes on what only they can read. The host tells each where the other is, and never gets the files.

- **Only a control computer can send:** once you have seen what would go and agreed, it signs from which computer, to which, which file or folder, and a fingerprint of the whole list with names, sizes and times. Both ends check that for themselves. If a file changes after you looked, nothing is sent.
- **A yes counts once:** a transfer that broke off goes on by itself for up to 2 days, but the yes cannot be used for anything else, and the same one is not taken twice. When you press stop, neither end accepts that yes any more; it takes another from you, with **Go on**.
- **The list is counted here:** the control computer in front of you works out the number of files, their size and the fingerprint from the list itself, rather than believe the other computer.
- **Each computer decides for itself:** which folders others may take from, and where it puts what it is sent, are only set on its own page, under **Files**. Both are off at first. Claude has no tool for changing them.
- **Nothing beside that:** links, `..` and the like do not lead out of an open folder, and masterbrain's own folder with its keys is never given out.
- **Nothing is replaced:** a second one of the same name becomes “name (2)”. Files get their names only once all of them are there and the SHA-256 of each is right. masterbrain does not open or run them.
- **What looks like a secret is held back:** password files, keys and database copies, such as `.env`, `*.pfx` and `*.bak`, are listed and not sent. Only when they are on the computer in front of you can you tick on the page that they are to go too. The database backups among them (`.bak`, `.bacpac`, `.dump`) can also be sent by asking Claude: a window lists the name of every one, nothing goes without **Accept**, it asks again each time, and with more than the window can show it does not send them. masterbrain looks at how the file begins to tell whether it is a real backup, so a password file renamed to `.bak` is still held back. Passwords and keys can only be sent on the page. `.git` folders and links never go.
- **What it costs:** whoever has a control computer can see and take what is in the folders that you opened, and can put files into the folder for them on other computers. So open only a folder meant for exchange, and think before you run a program that arrived.

## Opening the screen of another computer

This uses the Remote Desktop that comes with Windows. masterbrain only makes an encrypted way between the two computers, and neither looks at nor records what goes through it. Where they cannot reach each other directly, a relay passes on what only they can read.

- **Each computer decides for itself:** it is only turned on on its own page, and is off at first. Claude has no tool for turning it on or off.
- **Only a control computer gets in:** its key is proven as it connects, and the computer being opened looks at its own list rather than ask the host.
- **It still takes the Windows password:** masterbrain never handles or keeps it, and cannot sign in for you.
- **It leads to Remote Desktop only:** the control computer cannot name another program there, nor reach other computers on that network by way of it.
- **Turning it off ends it:** when it is turned off there, or that computer receives the new list without the control computer, what is open breaks off within seconds.
- **The firewall is left alone:** the line on the page does not change it. If it kept other computers on the network away from Remote Desktop before, it still does; if you once opened it for them, it is still open.
- **Removing a computer ends it too:** when you remove a computer whose screen is open, the control computer breaks off by itself, without waiting for the other to learn of it.
- **A new group starts with it off:** leaving, or joining another host, turns it off.
- **The entrance on the control computer:** only programs on that computer can use it, and it closes when nobody has for 10 minutes.
- **What it costs:** whoever has a control computer and knows the Windows password can use the other computer as if they sat at it, and that includes changing settings on its masterbrain page. Other programs on the control computer can get to its sign-in too, and try passwords there. So use a long one, and do not let Remote Desktop remember it.

## A host that works but may not approve

Besides doing work, the host decides who does what. Someone who has broken into it could give it every build and hand on files that were tampered with. So what such a host makes is kept apart:

- No other computer goes on to test or build with files that it made. Each checks that for itself. If the host cannot do a later step, the whole chain goes to another computer. If that only turns out half way, it is done again from the first step that the host did.
- Claude Code is not opened on it to edit code, and code that it hands in is not taken.
- For files that you fetch from it, and for its word that something passed, there is only the host to trust. You are told so when you fetch or merge.
- Every computer has to be on version 0.5 or later, because older ones do not know the rule. Each signs which version it is on, and those that have not confirmed it are listed. The same goes for computers that you add later: the page turns old ones away, but at that moment it has the version from the host, so look afterwards whether the new one is listed.

If you would rather not have to think about this, let the host only pass things on, or let it keep its right to approve.

## Adding a computer

What keeps strangers out is the 6-digit number that you compare on both computers, not the pairing code.

- **Usually there is nothing to see.** While nobody has pressed **Add a computer**, others on the same network do not see your computers, and a stranger who asks to join is not listened to. A computer that is not set up asks the network who is adding one while its page is open; its name is not in that.
- **For the 10 minutes after that,** anyone on the same network can see the names of that computer and the host, the host's public key and its network addresses, and can ask to join. Only the first one is heard, and you decide whether it gets in.
- **How the number is made.** Each side adds a random value. With the keys of both computers and the list to believe, they make up the 6 digits. The values are fixed before they are shown, so someone in between cannot try until the numbers match. Each time, they have one chance in a million to get in, and three to lead the new computer to a false host, because the other side lists three numbers.
- **You have to look.** The computer where you pressed **Add a computer** lists three numbers. Pick a wrong one and the computer is not let in. The new computer needs your yes too, so that it does not join a false host.
- **The 9 digits only find the other computer.** They stand for a throwaway key that iroh's public lookup knows it by. Whoever knows them is where someone on the same network is, and still has to get past the 6 digits.
- **If someone else gets in first,** you see a name you do not know, a number that does not match, or that someone “connected and left again”. Press **None of these** and start again.

## Adding the first laptop with a phone

Getting in takes two things: the picture from the host's screen, and the 6 digits of the authenticator on your phone.

- **What is in the picture:** the host's public key and a random secret. Someone who only knows which machine the host is does not get to try digits at all.
- **The digits are never sent.** Both sides prove to each other that they know the same ones (SPAKE2). If the code was swapped for that of another host, that host does not learn your digits, and the laptop does not join it.
- **Guesses run out.** There are 10 wrong tries in all, also after a restart. Each compares 3 sets of digits at most, so someone with the picture has a chance of about 3 in 100,000.
- **It closes by itself:** when another control computer has joined, after 10 wrong tries, after 14 days, or when the host may no longer approve. The authenticator's key is then deleted from the host. It can only be opened again at the host.
- **The host is trusted at that moment.** It signs for the laptop, so it has to be allowed to approve. Someone who had broken into it could add control computers anyway; this does not change that. Take approving away from the host once the laptop is in.

What to know:

- Someone who has both the picture and your unlocked phone can get in. Remove any control computer that you do not recognise at once.
- Someone who has only the picture cannot get in, but can use up the 10 tries, and then you have to go to the host again.
- While it is open, the authenticator's key is kept on the host, protected in the same way as the host's own key.
- SPAKE2 comes from RustCrypto's `spake2`, which according to its authors has had no independent audit. Should it have a flaw, an attacker would still need the picture first.

## New versions

A computer changes to a new version only if both of these are right, and it checks them itself:

1. **You want it:** a control computer signed “go to version X” after you pressed **Update all**. A yes counts for 30 days.
2. **The publisher made it:** the version and the hash of its file are signed with the publishing key. Its public half is built into masterbrain. The key itself is on no computer and not on GitHub: the publisher keeps it as a line of text and pastes it in to sign.

So these alone are not enough:

- **The download page or the publisher's GitHub account.** Whoever takes it over can put other files there, but they carry no good signature.
- **The host.** It passes your decision on. It can hold it back, but not make one up or bring an old one back.
- **The publishing key.** Whoever steals it also has to get a file onto the download page and you to agree to it.

And:

- It never goes back to an older version, however well signed.
- Only the signed file is started, and only after its hash was checked.
- Each computer can turn updates off on its own page.
- If the new version does not start, or cannot connect where the old one could, the old one is put back.

**What looking gives away:** control computers ask GitHub for one small file every 6 hours. It is the same request from everyone, with no name, number, version or project in it. GitHub sees your network address, as with any web page. It stops when you turn updates off on that computer. Nothing is counted.

## What it does not stop

- **A bad version that you agree to and that the publisher signed.** Signatures say who made it, not that it is good. Someone who controls the source code before it is signed gets past them.
- **Someone who has both the publishing key and a control computer.** They can put any program on every computer that takes updates, also those that you allow no work.
- **A new version that connects but is broken in some other way.** It is not noticed by itself. The way out is a newer version with the fault mended.

- **Someone who breaks into a host that may still approve.** Its key can approve anything. Take approving away from it to avoid this.
- **Someone who breaks into a host that may not approve.** They cannot make other computers run anything new. They can still see the code and results that pass through, delay or cancel work, run work from the last 7 days again, and keep from the others that a computer was removed, an approval taken back, or the host itself may no longer approve. If you let it go on working, they can also say that something passed when it did not, or hand you files that were tampered with.
- **The project's own code.** Approving “build this project” lets its build scripts and tests run on that computer. A computer that may send work can change those files, so allow only ones you trust to send.
- **Using earlier results again (`reuse`).** Whatever the last run left in those folders is there for the next one. Only the same task sent from the same computer shares them, and every other file is compared by content and put back to what was sent. Nothing is used again when all of `flow` runs together, so the check before a merge is not affected.
- **Builds on a control computer.** They run under the same account, so a bad program could approve things as you. Leave builds to computers that only work. Safer still, run masterbrain under a Windows account with few rights.
- **Someone who breaks into a computer that does work.** It can hand back bad results, or say that a test passed when it did not.
- **Anyone, or any AI, that can run commands on a control computer.** It can do what you can, and that includes setting up computers that allow it. The tools given to Claude cannot pair or merge, only reach projects that you added, and approve or change something only after you have said yes in a window, but letting Claude Code run any command without asking takes that protection away.
- **Settings that approve for you.** When a new task is sent from Claude Code, masterbrain has it open a window that asks you. The question and the answer do not go through the AI, only **Accept** counts and not declining, closing the window or no answer, only a control computer asks, and what is too long to be sure that all of it shows can only be approved on the page. But that program passes the answer on: with an `Elicitation` hook in Claude Code that answers by itself, nobody has looked. Do not set one up for masterbrain.
- **Programs that hide from cancelling.** Cancelling stops what a job started, but a program that means to get away may stay behind.
- **Settings changed from Claude.** Claude can ask to change what a computer may do and how much of it is used, to have a tool installed, to add or remove a project, to change the language, the start at sign-in and updates here, and to stop or resume all work. The same window opens each time. masterbrain itself writes what it says there, a new `masterbrain.toml` is shown whole, and nothing changes without **Accept**. A program that cannot show the window cannot change anything. Another computer still has to allow being set up. Pairing and removing computers, who may approve, that permission itself, VM passwords, the relay, agreeing to a new version and merging are only on the page: a hurried click there could let someone else in, or let things run that you have not looked at.
- **What an AI is shown.** When Claude checks progress it sees error summaries and the latest line of output, which go to Anthropic. It can also read up to 400 lines of a job's log at a time, the last ones or those about errors, for finding out why it failed. The rest of the log, and screenshots, stay on your computers unless you have it fetch and open them. Passwords are blanked where they are recognised, but do not let programs print real ones. Settings files such as `web.config` are needed for building and are sent as they are.

## When a change takes effect

After you remove a computer, take back an approval or take approving away, each computer goes by it once it has connected and received the new list. Those that have not are named at the top of **Computers**. Each computer signs that itself, so the host cannot answer for it.

## When a computer is lost

1. Remove it on a control computer. If the host is off, do so as soon as it is on.
2. If it was a control computer, look through **Computers** and **Approved tasks** and take off what you do not recognise. What it approved earlier does not end by itself.
3. Code that it already holds cannot be called back, so keep disks encrypted on computers you carry.

## Merging and git

When masterbrain itself runs git, git hooks are not run, because a task's branch may have changed them. Put checks that you need into a task in `masterbrain.toml`.

## Claude Code sessions on other computers

- They can read and edit the task's files only. They cannot run commands or use the network, and do not load the project's hooks or MCP settings.
- Changes they make to files such as `.claude`, `.mcp.json`, `.vscode`, git hooks and `masterbrain.toml` are not taken. The computer that takes the result in checks this again.
- Turns, time and the number at once are limited.
- They use the Claude account signed in on that computer.

## Relays

Only the newer way of connecting is used (version 3 of iroh's relay protocol). With older ones, a dishonest relay could use your sign-in at another relay and cut you off there; it could not read anything. A relay of your own has to be `iroh-relay` 1.6 or later.

## Choosing folders and disks

**Choose a folder** lists the names of folders on this computer and does not read any files. Only the page on this computer shows them. What the others see of each disk is its letter or path, its size, what is free and whether work can go on it.

When work goes on another disk, masterbrain makes a folder there that only your account, the system and administrators can open. A disk whose format cannot protect files, such as exFAT, cannot be chosen.

## Where keys and passwords are kept

- Windows: sealed with the system's data protection (DPAPI), for the same Windows account only.
- Mac and Linux: in files that only your account can read, not in the keychain. Programs run by the same account can read them. On a Mac, turn on FileVault, and take approving away from the host.
- VM passwords stay on their computer and are never sent to the host. VMware's `vmrun` takes them on its command line, where other programs on that computer may see them, so use a password made for testing. Hyper-V passwords are not on any command line.
- To use Hyper-V, the account has to be in the Windows group “Hyper-V Administrators”. That group can manage every VM on the computer, which comes close to being an administrator, and builds and tests run under the same account. Do this only for projects you trust. masterbrain does not add the account by itself; you run that line.

## Log

`audit.log` on the host records who paired, approved and sent what, where it ran and how it ended. See it with `masterbrain audit`. It lives on the host, so it proves nothing once someone has broken into the host.

## Updating

0.5 changes how computers find each other and how you compare the number. The connections and signatures there were are the same as in 0.4, so the two work together and nothing has to be paired again. Two things need the new version: to set up others from a control computer, the host, that computer and the one being set up; to let a host work that may not approve, all of them.

0.4 adds updates by themselves. It works together with 0.2 and 0.3, but those have to be brought to 0.4 by hand once.

0.3 adds joining by phone. All other checks are those of 0.2; the two work together, and nothing has to be paired again.

In 0.1, pairing and approving worked differently, and it cannot be mixed with newer versions. Every computer needs the new version, and has to be paired again; tasks have to be approved again. The steps are in the [install guide](install.en.md#updating).

## Reporting a problem

Please open an issue saying that you have a security problem to discuss in private, without the details.
