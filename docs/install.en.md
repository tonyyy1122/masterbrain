# Installing masterbrain

## Before you start

- Choose the **host**: a Windows PC or Mac that stays on and does not fall asleep, at home or at the office.
- On computers that will build, install the build tools you normally use: the .NET SDK, or Visual Studio (or its Build Tools) for .NET Framework.
- On computers that will test, have a VM in VMware or Hyper-V just for testing, with a Windows user made for testing and a clean snapshot (a checkpoint, in Hyper-V). With VMware it also needs VMware Tools; with Hyper-V, Windows 10 or Server 2016 or later in it.

## 1. Install it on every computer

**Windows.** Get `masterbrain.exe` from the [download page](https://github.com/tonyyy1122/masterbrain/releases/latest), copy it over and double-click it. The trial version is not signed, so Windows may show a warning; if the file is one you fetched yourself, press **More info**, then **Run anyway**. A page opens in your browser.

**Mac.** Get `masterbrain-mac.zip` from the [download page](https://github.com/tonyyy1122/masterbrain/releases/latest), unpack it, move masterbrain to **Applications** and open it there. The trial version is not registered with Apple, so the first time it is blocked: in **System Settings**, **Privacy & Security**, press **Open Anyway**.

Open the program again whenever you want the page back.

## 2. Set up the host

On the host's page, press **Make it the host**.

If the laptop is not with you, set it up with your phone as below. Otherwise go on to step 3.

### With only a phone at the host

The phone needs an authenticator app, such as Google's or Microsoft's.

**At the host:**

1. On the host's page, under **Set up with your phone, add the laptop from home**, press **Start**.
2. Scan the QR code with the authenticator, type the 6 digits it shows into the host's page and press **Next**. Do not take a picture of the QR code.
3. Take a picture of the 8 lines of digits and press **I have the picture**. They are the host's code.
4. Wait for the tick at **This host can be reached from other networks**, and tick **Start when you sign in to this computer**. Leave it on power with the lid open and the screen locked.

**At the laptop:**

1. Open masterbrain, open **On another network, or not found here?**, put the 8 lines there and press **Join**. You can type them from the picture, and are told which line has a mistake. Or press and hold the digits in the picture on the phone, copy them, and send them to the laptop.
2. Type the 6 digits that the authenticator shows now and press **Join**. The laptop is now a control computer.
3. Press **Take approving from the host**, as the page suggests.
4. Delete the picture, and the digits you sent to the laptop.

The code is good for 14 days and for one laptop. Add other computers from the laptop, as in step 3 below.

- **The host cannot be reached:** it may be asleep or without a network. That does not count as a wrong try.
- **After 10 wrong tries, when it has expired, or without the phone:** it has to be opened again at the host.
- **The phone is lost before the laptop is in:** whoever finds it has to unlock it first. Go to the host soon, press **Close it**, and look under **Computers** for any that you do not recognise.
- **The host uses a relay of its own:** its address is shown too. Take it down and enter it on the laptop under **Does the host use a relay of its own?**

## 3. Add the other computers

1. On the host's page, press **Add a computer**.
2. Open masterbrain on the new computer:
   - **On the same network,** it lists the host by itself. Press **Join** next to it.
   - **On another network,** open **On another network, or not found here?**, type the 9 digits that the host shows and press **Join**.
3. The new computer shows a number of 6 digits, and the host's page lists three numbers. If the same one is among them, press **Yes, it is there** on the new computer.
4. On the host, choose whether it is a **Work computer** or a **Control computer**, then press that number.

Add the laptop you carry first, as a **Control computer**. From then on you can press **Add a computer** on the laptop, with nobody at the host. Pick the number on the same computer where you pressed it.

- **Not listed, though on the same network:** check that **Add a computer** is still open (10 minutes) and that the firewall lets masterbrain through. Networks in offices and hotels often keep computers from seeing each other; the 9 digits work there.
- **The host uses a relay of its own:** with the 9 digits, enter its address too.
- **The new computer is still on 0.4:** open **Use the long pairing code** on the host and copy all of it.

Once the laptop is in, its page suggests taking approving away from the host. You can also open **Computers** on its page, choose the host on the left and press **Take approving from the host** under **Pairing and rights**. Then nobody who breaks into the host can make the others run what you have not approved. It can go on building and testing, with some [limits](security.en.md#a-host-that-works-but-may-not-approve).

The others become work computers, which only do what they are given. To send work from one of them, choose it under **Computers** and press **Let it send work too**.

A computer that falls asleep when idle is offline and gets no work. For those that should always be there, go to their own page and tick **Do not fall asleep while on power** under **Settings**, **Other**. The screen may still turn off; on battery or with the lid closed, they still sleep. The host does not need it: it never falls asleep from being idle.

Computers know each other by key and not by network address, so they reconnect by themselves after moving.

## 4. Choose what each computer may do

On the control computer, under **Computers**, choose each one on the left and tick on the right which work it may do. Whatever is not ticked is never sent to it. You can also tick this on the computer's own page.

- **It says that this is not allowed yet:** on that computer's own page, in **Settings** under **Other**, tick **A control computer may set this one up**. Once is enough. New computers ask when they join.
- **What it has found on itself:** see **What was found** on its own page, under **Computers**.

To let Claude Code edit code on a computer, it has to be installed and signed in there. masterbrain looks for your own and otherwise uses the one that comes with Claude Desktop. If something is missing, the page says what to do.

With several disks, choose the one for work under **Computers**. The files of builds and tests go there, where only your account can read them, and are deleted afterwards, except what a task is set to [use again](#building-only-what-has-changed). When you change it, running work finishes where it is. Files that were received are also kept for 14 days in masterbrain's own folder, so that they need not be sent again.

For tests in a VM, go to that computer's own page, choose it under **Computers** and press **Mark for testing** next to a VM. Testing reverts it to the snapshot and loses everything since, so never pick a VM you work in.

With Hyper-V:

- **Turning Hyper-V on:** it takes Windows Pro, Enterprise or Education. Home does not have it.
- **Letting your account use it:** if the page says that this account may not use Hyper-V yet, run the line it shows once as an administrator, then sign out and in.
- **Programs with windows on the desktop:** in Hyper-V Manager, set the VM's checkpoint type to Standard (the default, Production, does not keep anyone signed in), then sign in to the VM as the test user before you make the checkpoint.

If a build tool is missing, open **Tools that are not there** and press **Install**, on the control computer or on that computer's own page:

- **.NET SDK, Node.js, Claude Code:** they come from their makers' own sites and go in for this account only, without an administrator. Claude Code still has to be signed in once on that computer.
- **Visual Studio Build Tools:** for old .NET Framework projects. Windows asks once on that computer's screen, and someone has to press **Yes** there; there is no way round that. It takes several GB.
- **Other tools:** install them yourself on that computer, then press **Check again**.

## 5. Add a project

A project is a folder with your code. A computer without code needs none.

On the computer that holds the code, open **Projects** and press **Choose a folder…** under **Add a project**, go down to the folder and press **Use this folder**. You can also paste its path and press **Look at this folder**. masterbrain recognises .NET projects and proposes settings; look them over and press **Add**.

Before the first run, **Work** on a control computer's page lists everything the task does and waits for your approval. If you have approved a task of that name before, it marks what has changed, and **Show all of it** opens the rest. If you send it from Claude Code on a control computer, a window there asks you as well, and **Accept** in it approves the task. If none opens, if you chose **Decline**, or if the task is too long to show there, approve it on the page. What is approved is listed in **Settings** under **Approved tasks**, where you can take it back.

### 3D rendering and other work on a graphics card

A computer with an NVIDIA card and its driver shows the card under **Computers**. A task that needs one says how much graphics memory it wants, in `gpu_mb`:

```toml
[tasks.render]
kind = "build"
needs = { memory_mb = 8192, cpus = 4, gpu_mb = 6144, tools = ["blender"] }
timeout_minutes = 600
outputs = ["render/**"]
steps = [
  { name = "render", run = ["blender", "-b", "scene.blend", "-E", "CYCLES", "-o", "//render/frame_####", "-F", "PNG", "-s", "1", "-e", "250", "-a", "--", "--cycles-device", "OPTIX"] },
]
```

- **It runs in the background.** This is for rendering, not for modelling on another computer's screen.
- **The scene has to be complete.** Keep textures in the project's folder or packed into the scene, or they are missing on the other computer.
- **One job for each card.** Others wait. The limit is set next to those for memory and the processor: 90% unless you change it, and 0 keeps jobs off the card.
- **Blender** is found where its installer puts it. Another program can be given by its full path.
- **Only jobs that ask for a card are counted.** A program could use one without `gpu_mb`; masterbrain does not prevent that.
- **The host and the computer with the card** both need 0.8.

### Building only what has changed

Normally everything is built from scratch each time. For a large project, a task can name folders in `reuse` that stay until the next time, so that only what has changed is built again:

```toml
[tasks.quick]
kind = "test"
needs = { memory_mb = 4096, cpus = 4, os = "windows" }
reuse = ["bin", "obj"]
steps = [
  { name = "test", run = ["dotnet", "test", "Demo.sln"] },
]
```

- **Nothing else stays.** Every other file is first put back to what was sent this time.
- **Old files in those folders remain.** If `outputs` points into one, you may also get files from last time, such as an installer with an older version in its name. For files that you hand on, run the whole `flow`.
- **It builds from scratch by itself** when a file was removed or renamed, when a project file or package settings changed, when the last job did not go well, when masterbrain was restarted, and when the last build from scratch was more than a day ago. The log says why.
- **A failure is tried once more.** What fails on top of earlier results is done again from scratch at once, and only that counts. A real mistake therefore takes longer to come back. Both together stay within the task's time limit.
- **Before a merge it is always from scratch.** Nothing is used again when all tasks in `flow` run together. To be quick, run a task on its own that is not in `flow`.
- **It takes up disk space.** Up to 2 copies stay for each task, and 6 on one computer. They go when nobody has used them for a week, or when the disk has less than 20 GB left.
- **Versions:** update the computer that sends the work, the host and the one that does it to a version with this before you add `reuse`.

## 6. Connect Claude

Connect it where you talk to Claude, usually the control computer.

- **Claude Desktop:** press **Connect Claude Desktop** in **Projects** on the page and then **Install** in Claude. In a chat, say “build my-erp with masterbrain”.
- **Claude Code:** press **Connect Claude Code** in the same place and open it again. The Code tab in the desktop app uses this one too.
- **ChatGPT desktop or Codex:** in **Settings**, **MCP servers**, add a STDIO server with the full path of masterbrain as the command and `mcp` as its argument.

You can change settings by asking too, such as “let pc run tests and use at most 70% of its memory”, “add this folder to masterbrain” or “stop all work for now”. Claude Code opens a window that lists the change, and nothing changes until you choose **Accept**. Pairing computers, who may approve, VMs, the relay, updates and merging stay on the page. If your program cannot open such a window, make the change on the page as well.

When work that was sent from this computer is done or failed, a notice says so, also while the page is closed. What is done within a minute is not mentioned. To turn this off, untick **Tell me when work is done or failed** in **Settings**.

## 7. Send files

1. On the computer that is to take files, open its own **Files** page and press **Take them, into Downloads**, or choose another folder.
2. On a control computer's **Files** page, choose from which computer to which, then the file or folder. Look at the list and press **Send to …**.
3. To fetch files from another computer, first press **Open a folder…** on that computer's **Files** page.

If the connection breaks, it goes on by itself. One that stopped or did not finish goes on with **Go on**, without starting over; what has arrived is kept for 7 days. You can also tell Claude “send this folder to pc”: a window lists what would go, and nothing is sent until you choose **Accept**. Database backups on this computer can go that way too, if you say so, as in “send this backup to pc”. The host and both computers need a version that has the **Files** page.

## 8. Open the screen of another computer

On a control computer you can use another Windows computer through the Remote Desktop that comes with Windows, also when the two are on different networks. There is nothing to change on a router and nothing else to install.

1. On the computer to be opened, go to its own page, choose it under **Computers** and press **Let a control computer open this screen** under **Remote Desktop**.
2. If the page says that Windows' own Remote Desktop is off, run the line it shows once as an administrator, then press **Check again**.
3. On the control computer, choose that computer under **Computers**, press **Remote Desktop**, and sign in with its Windows account and password.

- **A warning about a certificate:** the first time, Windows says that it cannot tell who the other computer is, because that computer made its certificate itself. When you came by the button in masterbrain, its key has already shown that it is the right one, and you can go on.
- **The password:** the account needs one, and a PIN does not work. If that computer is signed in to with a Microsoft account, the user name is `MicrosoftAccount\your email address` and the password is the one of that account.
- **Editions of Windows:** the computer to be opened needs Pro, Enterprise or Education. Home can only open others.
- **Its own screen locks:** one person at a time can use it.
- **Close the window when done, and do not sign out:** masterbrain runs once you are signed in. After signing out there, or a restart that nobody has signed in after, it cannot be reached until someone signs in at that computer.
- **From a Mac:** the page shows an address, for a Remote Desktop program that you have installed.
- **Versions:** the host and both computers need a version that has this button.

## Relays

When two networks cannot connect directly, encrypted traffic goes through a relay. iroh's free public relays are used unless you change it; they are meant for trying things out.

Before relying on it for daily work, run your own: `iroh-relay`, from the iroh project, on a small server with a public address and a domain name. Enter its address as the **relay address** on each computer's page, the host first; computers added later take it over. It has to be `iroh-relay` 1.6 or later.

## A Mac laptop as the host

- **Leave the lid open.** masterbrain keeps it from sleeping when idle, but closing the lid still puts it to sleep, and the host is gone. Keep it on power with the lid open; the screen may turn off.
- **Sign in after a restart.** With **Start when you sign in** ticked, it starts only once you have signed in. Someone has to do so after a system update, too.
- **Turn on FileVault,** in **System Settings**, **Privacy & Security**. The host stores the code that passes through it.
- **If it asks to find devices on local networks,** press **Allow**, so that computers on the same network can connect directly.

## Updating

### From 0.4 on

1. When there is a new version, a control computer's page shows what changed and which computers it is for.
2. Press **Update all**. Each computer downloads it, checks its signature, and changes over once its work is done. The host goes after the others, and the computer in front of you goes last.
3. When that one changes over, the page loses its connection. Open masterbrain again.

- **Computers that are off** update by themselves if they connect within 30 days. After that, press **Update all** again.
- **Where it does not work,** the old version comes back by itself and the page says why. Press **Try again** once that is dealt with.
- **To keep a computer as it is,** untick **Change to a new version here once I agree to it on a control computer** on its own page.
- **On a Mac,** the system may ask again to find devices on local networks; press **Allow**. If nobody is there, it goes over the relay until then.
- **The file you first downloaded** does not bring the old version back when you open it.
- **Claude can stay open.** The next time it uses masterbrain after an update, it changes to the new version by itself. When you update from 0.10.1 or earlier, connect it again once: in Claude Code, choose masterbrain and then Reconnect under `/mcp`; close and open any other program.

0.4 itself still has to be put on every computer by hand.

### From 0.2 or 0.3

- If you had connected Claude Desktop, press **Connect Claude Desktop** on the page once more afterwards. Claude keeps a copy of the old program, which could otherwise start the old version again.

Put the new version in place and open it. Nothing has to be paired or approved again. 0.2 and 0.3 work together; only setting up by phone needs 0.3 on both the host and the laptop.

### From 0.1

0.1 cannot be mixed with newer versions, and pairing and approving have to be done once more.

1. Put the new version on every computer and open it there.
2. The host stays the host. The others go back to the first screen.
3. Join them again as in step 3 above, and tick what each may do as in step 4.
4. Approve each task again when it first runs.

Project folders, branches and `masterbrain.toml` stay as they are. Work that had not finished has to be sent again.

## Removing it

In **Settings**, untick **Start when you sign in**, press **Quit masterbrain**, and delete the program and its folder: `%LOCALAPPDATA%\masterbrain` on Windows, `~/Library/Application Support/masterbrain` on a Mac.
