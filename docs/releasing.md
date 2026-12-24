# 发布新版 / Publishing a version

写给发布 masterbrain 的人。For the person who publishes masterbrain.

## 第一次 / Once

1. 在笔电打开 masterbrain，展开页面最下面的**我是发布 masterbrain 的人**，按**做两把发布钥匙**。
2. 第一把存进密码管理器，第二把放在别的地方，例如印出来。照画面贴回来确认。
3. 把画面最后的两行（公开的那一半）写进 `release-keys.txt`，合并到 main。
4. 勾选**下载页有还没签名的新版时，在这台告诉我**。

钥匙不要放进这个仓库、GitHub 的 secrets，也不要贴到任何对话里。

The two public lines go into `release-keys.txt`. The keys themselves never go into this repository, into GitHub's secrets, or into any chat.

## 每次 / Each time

1. 改 `Cargo.toml` 的版本号，写好 `packaging/changes.zh.txt` 和 `packaging/changes.en.txt`，合并到 main。
2. 在 GitHub 的 **Actions** 选 **release**，按 **Run workflow**。它会测试、编译，做出一个只有你看得到的草稿。
3. 在 **Releases** 打开草稿，看过再按 **Publish release**。从这一步起才公开。
4. 笔电的页面会显示它在等签名。核对码要和第 2 步画面最后写的一样。贴上第一把钥匙，按**签名**，再按**全部更新**。
5. 要让别人也能自动更新，把页面写的那个 `release.signed.json` 加到同一个 Release。

Nothing is public before **Publish release**, and no computer takes a version before it is signed.

## 出了问题 / When something goes wrong

- **发布了坏版本：** 先按**停止更新**，再发一个版本号更大的修好的版本。不能换回旧的版本号。
- **第一把钥匙不见或被偷：** 做两把新的，把公开的两行换进 `release-keys.txt`，用**备用钥匙**签这个新版。之后旧钥匙就没用了。被偷的话要尽快，在那之前不要同意不是你发布的版本。
- **两把都不见：** 每台电脑要再手动装一次带新钥匙的版本。

A lost or stolen key is replaced by a version that holds two new ones and is signed with the spare. If both are gone, every computer needs one more install by hand.

## 给写程式的人 / For whoever changes the code

- 新版要能和前一版的主机、电脑互通，因为它们会混用一阵子。真的做不到时，先发一个两边都懂的版本，再把 `packaging/oldest.txt` 提高到它。
- `app/state.json`、`release.json` 和 `Wanted` 会被旧版读到：只能加字段，不能改掉或拿掉。
- 设置文件要让前一版也读得懂，不然换回旧版会打不开。

A new version has to work with the one before it. If it cannot, publish one in between that knows both, and raise `packaging/oldest.txt` to it. Older versions read `app/state.json`, `release.json` and `Wanted`: add fields, never change them.
