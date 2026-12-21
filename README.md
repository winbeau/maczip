<div align="center">
  <img src="docs/assets/icon.png" width="128" alt="MacZip 图标">
  <h1>MacZip</h1>
  <p><b>macOS 原生的压缩与解压工具</b><br>Swift 写界面，Rust 写引擎，界面用系统的液态玻璃。</p>

  <p>
    <a href="https://github.com/winbeau/maczip/actions/workflows/ci.yml"><img src="https://github.com/winbeau/maczip/actions/workflows/ci.yml/badge.svg" alt="CI"></a>
    <img src="https://img.shields.io/badge/macOS-26%2B-0A84FF?logo=apple&logoColor=white" alt="macOS 26+">
    <img src="https://img.shields.io/badge/Swift-6-F05138?logo=swift&logoColor=white" alt="Swift 6">
    <img src="https://img.shields.io/badge/Rust-2021-DEA584?logo=rust&logoColor=white" alt="Rust">
    <a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-2ea44f" alt="MIT 许可证"></a>
  </p>

  <p><a href="https://winbeau.github.io/maczip/">演示页</a> · <a href="https://github.com/winbeau/maczip/releases/latest">下载</a> · <a href="#安装">安装</a> · <a href="#功能">功能</a> · <a href="#从源码构建">构建</a></p>

  <img src="docs/assets/browser.png" width="760" alt="不解压直接浏览压缩包">
</div>

## 功能

- **常见格式都能开**：zip、7z、tar、tar.gz、tar.bz2、tar.xz、tar.zst 可以压缩和解压，rar 只解压。
- **不解压直接看**：打开压缩包像打开文件夹一样浏览，可以只取出其中几个文件，也可以按空格预览。
- **直接改压缩包**：往里粘贴或拖入新文件、直接在行上改名、删除，压缩包文件随即更新，不用解开再重新打包。
- **访达集成**：右键菜单、工具栏按钮、双击打开、空格预览、拖进拖出，可以设成系统默认的打开方式。
- **中文文件名不乱码**：Windows 上打的 GBK 压缩包自动识别编码，不需要手动选。
- **加密**：zip 和 7z 支持 AES-256 密码，7z 还可以连文件名一起加密。
- **压缩包图标可换**：内置 7 套图标，也可以导入自己的方形图片。
- **中文和英文界面**：默认跟随系统语言，也可以在设置里固定；访达菜单、空格预览和命令行一起换。
- **安全解压**：压缩包里的 `../` 之类的路径不会写到目标文件夹以外；取消任务不会留下半成品。

<div align="center">
  <img src="docs/assets/doc-icons.png" width="700" alt="内置的 7 套压缩包图标">
</div>

## 支持的格式

| 格式 | 解压 | 压缩 | 密码 | 在包内添加、改名、删除 |
|---|:-:|:-:|:-:|:-:|
| zip | ✅ | ✅ | ✅ AES-256、ZipCrypto（只读） | ✅ 原有内容不重新压缩 |
| 7z | ✅ | ✅ | ✅ AES-256，可加密文件名 | ✅ 重新打包 |
| tar / tar.gz / tar.bz2 / tar.xz / tar.zst | ✅ | ✅ | — | ✅ 流式重写 |
| gz / bz2 / xz / zst（单个文件） | ✅ | — | — | — |
| rar（含 RAR5） | ✅ | — | ✅ | — |
| 分卷（.001、.z01、.part1.rar） | ✅ | 仅命令行 | 同上 | — |

## 安装

1. 到 [Releases](https://github.com/winbeau/maczip/releases/latest) 下载 `MacZip-x.y.z.dmg`。
2. 双击打开，把 MacZip 拖进“应用程序”文件夹。
3. 第一次打开如果被系统拦住，到 系统设置 → 隐私与安全性 里点“仍要打开”。也可以在终端里运行一次：

   ```bash
   xattr -dr com.apple.quarantine /Applications/MacZip.app
   ```

<div align="center">
  <img src="docs/assets/dmg.jpg" width="460" alt="安装包窗口：把 MacZip 拖到应用程序文件夹">
</div>

需要 macOS 26 或更新的系统、Apple 芯片的 Mac。被系统拦住是因为安装包没有开发者证书签名，也没有公证，见[已知限制](#已知限制)。也可以[从源码构建](#从源码构建)。

装好以后：

1. **打开访达扩展**：系统设置 → 通用 → 登录项与扩展 → 访达扩展，打开 MacZip。右键菜单和工具栏按钮由它提供。
2. **设为默认打开方式**：MacZip 的设置（`⌘,`）→ 默认打开方式 →“全部用 MacZip 打开”。
3. **刷新图标**：设置 → 压缩包图标 →“刷新访达里的图标”。访达里的压缩包还显示别的压缩软件的图标时点一次。
4. **换压缩包图标**（可选）：同一处点一套预设，或导入自己的图片。

## 使用

| 想做什么 | 怎么做 |
|---|---|
| 压缩 | 访达里选中文件 → 右键“压缩为 xxx.zip”，或点工具栏上的 MacZip 按钮；也可以把文件拖到 MacZip 窗口或程序坞图标上 |
| 解压 | 右键“解压到当前文件夹”；或双击打开后点“解压” |
| 只取几个文件 | 打开压缩包，把文件直接拖到访达 |
| 预览 | 访达里选中压缩包按空格；在 MacZip 里选中包内的文件按空格 |
| 往包里加文件 | 访达里拷贝（`⌘C`）后在压缩包窗口按 `⌘V`；或把文件拖进窗口（拖到某个文件夹上就加进那个文件夹）；或点工具栏的“添加” |
| 给包里的文件改名 | 选中后点一下名字，或按 `F2`，直接在行上改，回车确认、`Esc` 放弃 |
| 删除包里的文件 | 打开压缩包，选中后按 `⌘⌫`，或右键“从压缩包中删除…” |
| 换界面语言 | 设置（`⌘,`）→ 语言：跟随系统、简体中文或 English |

### 命令行

应用包里带一个命令行工具 `mz`（`MacZip.app/Contents/Helpers/mz`）：

```bash
mz l 资料.7z                      # 列出内容
mz x 资料.7z -o 输出目录           # 解压
mz a 备份.zip 文档/ 照片/ -p 密码   # 压缩并加密
mz a 大文件.7z 视频/ -v 700m       # 分卷
mz u 资料.zip 新文件.txt --into 文档  # 往压缩包里加文件，放进包内的“文档”文件夹
mz rn 资料.zip 文档/旧名.txt 新名.txt # 给包里的文件或文件夹改名
mz d 资料.zip 草稿/ 旧版.docx      # 从压缩包里删除
mz t 资料.rar                     # 校验
```

`mz` 的提示文字跟随终端的语言设置（`LANG` 等），也可以用 `MZ_LANG=zh` 或 `MZ_LANG=en` 指定。

## 从源码构建

需要 macOS 26 或更新的系统、Xcode 26 或更新的版本、Rust，以及 [XcodeGen](https://github.com/yonaskolb/XcodeGen)。

```bash
brew install xcodegen
git clone https://github.com/winbeau/maczip.git
cd maczip
scripts/build-app.sh --install
```

`build-app.sh` 依次做这几件事：编译 Rust 引擎并生成 Swift 接口，用 `apple/project.yml` 生成 Xcode 工程，编译应用和两个扩展，生成压缩包图标，最后签名。不带 `--install` 时产物在 `dist.noindex/MacZip.app`。

做安装包（生成 `dist.noindex/MacZip-版本号.dmg`）：

```bash
scripts/make-dmg.sh
```

界面文字在源码里写中文，英文译文放在 `apple/Shared/Localizable.xcstrings`。加了新的文字以后：

```bash
scripts/i18n.py check   # 有没有漏掉没本地化的文字
scripts/i18n.py sync    # 把新文字收进译文表，并列出还缺英文的
```

只跑引擎的测试：

```bash
cargo test --workspace
```

## 结构

```
crates/
  maczip-core/   引擎：各种格式的读写、编码识别、分卷、安全解压、进度与取消
  maczip-ffi/    用 UniFFI 把引擎包成 Swift 能调用的接口
  maczip-cli/    命令行工具 mz
apple/
  MacZip/            主程序：窗口、任务、设置
  MacZipFinder/      访达扩展：右键菜单和工具栏按钮
  MacZipQuickLook/   空格预览扩展
  Shared/            三者共用的代码
scripts/         构建脚本
docs/            演示页
```

zip、7z、tar 这些容器格式的解析和写入是这个项目自己实现的，参照 7-Zip 的格式文档。压缩算法和加密算法用 crates.io 上的库：`flate2`、`bzip2`、`zstd`、`lzma-rust2`、`ppmd-rust`、RustCrypto；RAR 解压用 `rars`。

访达扩展运行在沙盒里，自己不碰文件，只把“对哪些文件做什么”交给主程序。这个请求带有按本机硬件标识算出的签名，主程序验过才直接执行；验不过的（比如网页发起的链接）会先问你。

## 已知限制

- **没有开发者证书签名，也没有公证**。下载的安装包第一次打开会被系统拦住，需要手动放行（见[安装](#安装)）。
- **只支持 Apple 芯片的 Mac**，没有 Intel 版本。
- **换图标后要重新打开一次访达**。访达会记住每种文件的旧图标，MacZip 换完图标会问你要不要现在刷新；之后也可以在设置里点“刷新访达里的图标”。
- **自定义图标靠改写应用包实现**：把图标写进应用包再重新做本机签名。换成开发者证书签名后这个办法不能用，应用会拒绝并说明原因。
- **rar 只能解压**。RAR 的压缩算法不开放。
- **界面语言只有简体中文和英文**。系统是其他语言时显示英文。
- **往加密的压缩包里加文件需要密码**：新文件要用同一个密码加密；7z 改名、删除也要密码，因为内容要重新打包。
- **“MacZip”这个名字和一个已有的同类软件重名**，正式发布前会改名。

## 许可

[MIT](LICENSE)。

用到的第三方库各有自己的许可证（MIT、Apache-2.0、BSD 等），都通过 crates.io 引入，没有把它们的源码放进这个仓库。RAR 解压用的是纯 Rust 的 `rars`（Apache-2.0）。
