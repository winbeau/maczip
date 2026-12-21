#!/usr/bin/env python3
"""界面文字的中英文检查和整理。

源码里的界面文字写的是中文，英文译文放在 apple/Shared/Localizable.xcstrings。
编译时（SWIFT_EMIT_LOC_STRINGS）编译器会把每个可本地化的字符串连同它在源码里的位置写进
*.stringsdata，这个脚本靠它来做三件事：

  check   找出源码里含中文、却没有被当成可本地化字符串的字面量（它们在英文界面下会照样显示中文）
  wrap    把 check 找到的字面量套上 String(localized:)
  sync    把编译器列出的字符串同步进 .xcstrings，并列出还没有英文译文的条目

先运行 scripts/build-app.sh 再用。日志（Log.）、print 和 Debug.swift 里的文字是给开发者看的，不翻译；
个别不该翻译的字面量在行尾加注释 `// i18n:skip`。
"""
import glob
import json
import os
import re
import subprocess
import sys

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
APPLE = os.path.join(ROOT, "apple")
CATALOG = os.path.join(APPLE, "Shared", "Localizable.xcstrings")
SOURCE_DIRS = ["MacZip", "Shared", "MacZipFinder", "MacZipQuickLook"]
SOURCE = "zh-Hans"   # 源码里写的语言
SKIP_FILES = {"Debug.swift"}
SKIP_LINE = re.compile(r"Log\.\w+\.\w+\(|\bprint\(|i18n:skip")
CJK = re.compile(r"[\u3400-\u9fff]")


def stringsdata():
    files = glob.glob(os.path.join(APPLE, "build.noindex", "**", "*.stringsdata"), recursive=True)
    if not files:
        sys.exit("没有找到 .stringsdata，先运行 scripts/build-app.sh")
    return files


PLACEHOLDER = re.compile(r"%(\d+\$)?[@a-z]+")


def extracted():
    """编译器认定可本地化的字符串：{文件: ({(行, 列)}, {没有位置的键})}。

    列是引号所在的字节位置。少数字符串（比如属性初始值里的）编译器不给位置，只能按内容比对。
    """
    found = {}
    for path in stringsdata():
        data = json.load(open(path, encoding="utf-8"))
        source = data.get("source")
        if not source:
            continue
        spots, loose = found.setdefault(os.path.realpath(source), (set(), set()))
        for entries in data.get("tables", {}).values():
            for e in entries:
                loc = e.get("location")
                if loc:
                    spots.add((loc["startingLine"], loc["startingColumn"]))
                else:
                    loose.add(PLACEHOLDER.sub("\0", e["key"]))
    return found


def as_key(text, a, b):
    """字面量变成键以后的样子：插值换成占位符，转义还原。只用来和没有位置的键比对。"""
    body = text[a + 1:b - 1]
    out, i = [], 0
    while i < len(body):
        if body.startswith("\\(", i):
            depth, i = 1, i + 2
            while i < len(body) and depth:
                depth += body[i] == "("
                depth -= body[i] == ")"
                i += 1
            out.append("\0")
        elif body[i] == "\\" and i + 1 < len(body):
            out.append({"n": "\n", "t": "\t"}.get(body[i + 1], body[i + 1]))
            i += 2
        else:
            out.append(body[i])
            i += 1
    return "".join(out)


def literals(text):
    """源码里最外层的字符串字面量：(开始下标, 结束下标)。跳过注释，插值里嵌套的字符串算在外层里。"""
    out = []
    i, n = 0, len(text)

    def string_end(i):
        # i 指向开头的引号，返回结尾引号之后的下标
        if text.startswith('"""', i):
            j = i + 3
            while j < n and not text.startswith('"""', j):
                j = skip_piece(j)
            return j + 3
        j = i + 1
        while j < n and text[j] != '"':
            j = skip_piece(j)
        return j + 1

    def skip_piece(j):
        if text[j] == "\\" and j + 1 < n:
            if text[j + 1] == "(":
                depth, j = 1, j + 2
                while j < n and depth:
                    if text[j] == '"':
                        j = string_end(j)
                        continue
                    depth += text[j] == "("
                    depth -= text[j] == ")"
                    j += 1
                return j
            return j + 2
        return j + 1

    while i < n:
        if text.startswith("//", i):
            i = text.find("\n", i)
            i = n if i < 0 else i
        elif text.startswith("/*", i):
            i = text.find("*/", i)
            i = n if i < 0 else i + 2
        elif text[i] == '"':
            end = string_end(i)
            out.append((i, end))
            i = end
        else:
            i += 1
    return out


def unlocalized():
    """含中文但没有被本地化的字面量：[(文件, 行号, 开始下标, 结束下标, 字面量)]。"""
    known = extracted()
    missing = []
    for d in SOURCE_DIRS:
        for path in sorted(glob.glob(os.path.join(APPLE, d, "*.swift"))):
            if os.path.basename(path) in SKIP_FILES:
                continue
            text = open(path, encoding="utf-8").read()
            lines = text.split("\n")
            starts = [0]
            for line in lines:
                starts.append(starts[-1] + len(line) + 1)
            spots, loose = known.get(os.path.realpath(path), (set(), set()))
            for a, b in literals(text):
                lit = text[a:b]
                if not CJK.search(lit):
                    continue
                line = text.count("\n", 0, a) + 1
                column = len(text[starts[line - 1]:a].encode("utf-8")) + 1
                if (line, column) in spots or SKIP_LINE.search(lines[line - 1]) or as_key(text, a, b) in loose:
                    continue
                missing.append((path, line, a, b, lit))
    return missing


def without_ui_bundle():
    """两个扩展会用到的代码里，取文字时没带 `bundle: .ui` 的地方。

    扩展在沙盒里，自己的语言设置改不了，要靠 `Bundle.ui` 才能跟着设置里选的语言走
    （见 Shared/UILanguage.swift）。主程序自己的代码不需要。
    """
    found = []
    for folder in ("Shared", "MacZipFinder", "MacZipQuickLook"):
        for path in sorted(glob.glob(os.path.join(APPLE, folder, "*.swift"))):
            for number, line in enumerate(open(path, encoding="utf-8"), 1):
                if line.count("String(localized:") > line.count("bundle: .ui"):
                    found.append((path, number, line.strip()))
    return found


def cmd_check():
    missing = unlocalized()
    for path, line, _, _, lit in missing:
        print(f"{os.path.relpath(path, ROOT)}:{line}: {lit}")
    if missing:
        sys.exit(f"有 {len(missing)} 处含中文的文字没有本地化")
    plain = without_ui_bundle()
    for path, line, text in plain:
        print(f"{os.path.relpath(path, ROOT)}:{line}: {text}")
    if plain:
        sys.exit(f"有 {len(plain)} 处扩展会用到的文字没带 bundle: .ui")
    print("源码里的界面文字都已本地化")


def cmd_wrap():
    by_file = {}
    for path, _, a, b, _ in unlocalized():
        by_file.setdefault(path, []).append((a, b))
    for path, spans in by_file.items():
        text = open(path, encoding="utf-8").read()
        for a, b in sorted(spans, reverse=True):
            text = text[:a] + "String(localized: " + text[a:b] + ")" + text[b:]
        open(path, "w", encoding="utf-8").write(text)
        print(f"{os.path.relpath(path, ROOT)}: 套上了 {len(spans)} 处")


def cmd_sync():
    subprocess.run(["xcrun", "xcstringstool", "sync", CATALOG, "--stringsdata", *stringsdata()], check=True)
    catalog = json.load(open(CATALOG, encoding="utf-8"))
    # 源码里已经不用的条目直接删掉
    stale = [k for k, e in catalog["strings"].items() if e.get("extractionState") == "stale"]
    for key in stale:
        del catalog["strings"][key]
    missing = []
    for key, entry in sorted(catalog["strings"].items()):
        localizations = entry.setdefault("localizations", {})
        # 中文也要明写一份（内容就是源码里的原文）。不写的话打出来的包里没有中文的文字表，
        # 系统在中文环境下找不到，就会退回去用英文那一份。
        localizations.setdefault(SOURCE, {"stringUnit": {"state": "translated", "value": key}})
        if "en" not in localizations:
            missing.append(key)
    json.dump(catalog, open(CATALOG, "w", encoding="utf-8"), ensure_ascii=False, indent=2, sort_keys=True)
    for key in missing:
        print(json.dumps(key, ensure_ascii=False))
    if stale:
        print(f"（删掉了 {len(stale)} 条源码里已经不用的旧条目）", file=sys.stderr)
    if missing:
        sys.exit(f"有 {len(missing)} 条还没有英文译文")
    print(f"{len(catalog['strings'])} 条文字都有英文译文")


if __name__ == "__main__":
    commands = {"check": cmd_check, "wrap": cmd_wrap, "sync": cmd_sync}
    if len(sys.argv) != 2 or sys.argv[1] not in commands:
        sys.exit(__doc__)
    commands[sys.argv[1]]()
