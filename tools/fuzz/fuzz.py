#!/usr/bin/env python3
"""サーバーに、でたらめな編集と要求を送り続ける。

    cargo build --release && python3 -I tools/fuzz/fuzz.py [--seed 種] [--count 回数] [ディレクトリ]...

ディレクトリは読むだけで、書かない。なければ `tests/fixtures/` の写しを使い、ディスクの上でも書き換える。
種ごとに 1 つのサーバーを相手にして、次を確かめる。

- どの要求にもちょうど 1 度、仕様に合う形で、`LIMIT` 秒以内に応える。落ちない。
- 範囲が文書の中にある。
- 整形・名前の変更・コードアクションの編集を当てても、文書が壊れない。整形は 2 度目に何も変えない。
- 編集を重ねた後の答えが、同じ内容を新しいサーバーで開いたときと同じ。

誤りがあれば、種と直前の操作を出して、終了コード 1 で終わる。`--seed 種 --count 1` で、同じ操作を繰り返す。
"""

import argparse
import json
import random
import re
import shutil
import sys
import tempfile
import time
from collections import Counter
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from protocol import ROOT, Failure, Server, default_server, path_of, uri_of  # noqa: E402

# 1 つの要求にかけてよい秒数。索引を作り終えてから数える。
LIMIT = 1.0
STEPS = 120
# 一度に開く文書の数と、開く文書の大きさ。
OPENED = 6
LARGEST = 2_000_000

LANGUAGES = {
    ".graphql": "graphql",
    ".graphqls": "graphql",
    ".gql": "graphql",
    ".ts": "typescript",
    ".tsx": "typescriptreact",
    ".js": "javascript",
    ".jsx": "javascriptreact",
    ".vue": "vue",
    ".svelte": "svelte",
}
PIECES = [
    "{", "}", "(", ")", "[", "]", "$", "@", "!", "|", "&", ":", "=", "...", '"', '"""', "#", "\\",
    "`", "${", "${a}", "gql`", "/* GraphQL */ `", "\n", "\r\n", "\r", "\t", " ", ",", "\0", "\ufeff",
    "あ", "😀", "e\u0301", "\u2028", "0", "-1.5e3", "null", "true", "on", "type", "query", "extend",
    "{ __typename }", "query Q($a: Int = 1) { a(b: $a) }", "fragment F on Query { ...F }",
    "type A implements B & C { a(b: [Int!]! = [1]): A! @deprecated }", "union U = | A | B",
    "directive @d(a: Int) repeatable on FIELD | OBJECT", "extend type Query { z: Int }",
    'enum E { "x" A B }', "input I @oneOf { a: Int = 1 }", "</script>", "<script>", "//", "/*",
]  # fmt: skip
POINTED = ["definition", "typeDefinition", "implementation", "hover", "documentHighlight",
           "references", "completion", "signatureHelp", "prepareRename", "rename"]  # fmt: skip
WHOLE = ["diagnostic", "documentSymbol", "foldingRange", "selectionRange", "formatting",
         "rangeFormatting", "semanticTokens/full", "semanticTokens/range", "codeAction"]  # fmt: skip
TOKENS = {
    "requests": {"full": True, "range": True},
    "tokenTypes": ["type", "interface", "enum", "enumMember", "property", "parameter", "variable",
                   "function", "decorator"],
    "tokenModifiers": ["declaration", "deprecated", "defaultLibrary"],
    "formats": ["relative"],
}  # fmt: skip


def taso_code():
    """Taso Code の宣言（`src/lsp.rs` の `typed_initialize_params`）。"""
    return {
        "general": {"positionEncodings": ["utf-32", "utf-16"]},
        "workspace": {
            "configuration": True, "applyEdit": True, "executeCommand": {},
            "workspaceEdit": {"documentChanges": True, "resourceOperations": ["rename"]},
            "fileOperations": {"willRename": True},
            "didChangeWatchedFiles": {"dynamicRegistration": True, "relativePatternSupport": True},
            "diagnostics": {"refreshSupport": True},
        },
        "window": {"workDoneProgress": True},
        "textDocument": {
            "synchronization": {"didSave": True},
            "completion": {"completionItem": {
                "snippetSupport": True, "resolveSupport": {"properties": ["additionalTextEdits"]},
            }},
            "signatureHelp": {},
            "hover": {"contentFormat": ["markdown", "plaintext"]},
            "definition": {"linkSupport": True},
            "publishDiagnostics": {"dataSupport": True},
            "codeAction": {
                "codeActionLiteralSupport": {"codeActionKind": {"valueSet": ["", "quickfix"]}},
                "isPreferredSupport": True, "dataSupport": True,
                "resolveSupport": {"properties": ["edit", "command"]},
            },
            "rename": {"prepareSupport": True},
        },
        "experimental": {"serverStatusNotification": True},
    }  # fmt: skip


def vscode():
    """`vscode-languageclient` の宣言のうち、サーバーの見るもの。"""
    markup = ["markdown", "plaintext"]
    link = {"dynamicRegistration": True, "linkSupport": True}
    return {
        "general": {
            "positionEncodings": ["utf-16"], "markdown": {"parser": "marked", "version": "1.1.0"},
            "staleRequestSupport": {"cancel": True, "retryOnContentModified": []},
        },
        "workspace": {
            "workspaceFolders": True, "configuration": True, "applyEdit": True,
            "workspaceEdit": {
                "documentChanges": True, "resourceOperations": ["create", "rename", "delete"],
                "failureHandling": "textOnlyTransactional", "normalizesLineEndings": True,
                "changeAnnotationSupport": {"groupsOnLabel": True},
            },
            "didChangeWatchedFiles": {"dynamicRegistration": True, "relativePatternSupport": True},
            "symbol": {
                "symbolKind": {"valueSet": list(range(1, 27))}, "tagSupport": {"valueSet": [1]},
                "resolveSupport": {"properties": ["location.range"]},
            },
            "semanticTokens": {"refreshSupport": True}, "diagnostics": {"refreshSupport": True},
        },
        "window": {"workDoneProgress": True, "showMessage": {}, "showDocument": {"support": True}},
        "textDocument": {
            "synchronization": {"dynamicRegistration": True, "didSave": True},
            "publishDiagnostics": {
                "relatedInformation": True, "tagSupport": {"valueSet": [1, 2]}, "dataSupport": True,
            },
            "diagnostic": {"relatedDocumentSupport": True, "relatedInformation": True},
            "completion": {
                "contextSupport": True, "insertTextMode": 2,
                "completionItem": {
                    "snippetSupport": True, "commitCharactersSupport": True,
                    "documentationFormat": markup, "deprecatedSupport": True,
                    "preselectSupport": True, "tagSupport": {"valueSet": [1]},
                    "insertReplaceSupport": True, "labelDetailsSupport": True,
                    "resolveSupport": {
                        "properties": ["documentation", "detail", "additionalTextEdits"],
                    },
                },
                "completionItemKind": {"valueSet": list(range(1, 26))},
            },
            "hover": {"contentFormat": markup},
            "signatureHelp": {
                "contextSupport": True,
                "signatureInformation": {
                    "documentationFormat": markup, "activeParameterSupport": True,
                    "parameterInformation": {"labelOffsetSupport": True},
                },
            },
            "definition": link, "typeDefinition": link, "implementation": link,
            "documentSymbol": {
                "hierarchicalDocumentSymbolSupport": True, "tagSupport": {"valueSet": [1]},
                "symbolKind": {"valueSet": list(range(1, 27))},
            },
            "codeAction": {
                "codeActionLiteralSupport": {"codeActionKind": {"valueSet": ["", "quickfix"]}},
                "isPreferredSupport": True, "disabledSupport": True, "dataSupport": True,
            },
            "rename": {"prepareSupport": True, "prepareSupportDefaultBehavior": 1},
            "foldingRange": {"rangeLimit": 5000, "lineFoldingOnly": True},
            "semanticTokens": TOKENS,
        },
    }  # fmt: skip


def utf8():
    declared = vscode()
    declared["general"]["positionEncodings"] = ["utf-8", "utf-16"]
    del declared["textDocument"]["foldingRange"]["lineFoldingOnly"]
    return declared


CLIENTS = {"nothing": dict, "taso": taso_code, "vscode": vscode, "utf8": utf8}


class Document:
    def __init__(self, uri, language, text):
        self.uri = uri
        self.language = language
        self.text = text
        self.version = 1


def starts_of(text):
    """それぞれの行の始まり。サーバーと同じく、`\\n` だけで区切る。"""
    return [0, *(match.end() for match in re.finditer("\n", text))]


def units(text, is_utf8):
    if is_utf8:
        return len(text.encode("utf-8", "replace"))
    return len(text) + sum(character > "\uffff" for character in text)


def position(text, offset, is_utf8):
    start = text.rfind("\n", 0, offset) + 1
    line = text.count("\n", 0, offset)
    return {"line": line, "character": units(text[start:offset], is_utf8)}


class Text:
    """範囲を確かめながら、位置に直すもの。"""

    def __init__(self, text, is_utf8):
        self.text = text
        self.starts = starts_of(text)
        self.is_utf8 = is_utf8
        self.lines = {}

    def offset(self, place):
        if place["line"] >= len(self.starts):
            raise Failure(f"文書の外の行: {place}")
        at = self.columns(place["line"]).get(place["character"])
        if at is None:
            raise Failure(f"行の外か、文字の途中の列: {place}")
        return at

    def columns(self, line):
        """行の中の、列ごとのオフセット。"""
        if line not in self.lines:
            start = self.starts[line]
            end = self.starts[line + 1] - 1 if line + 1 < len(self.starts) else len(self.text)
            column, found = 0, {}
            for at in range(start, end):
                found[column] = at
                column += units(self.text[at], self.is_utf8)
            found[column] = end
            self.lines[line] = found
        return self.lines[line]

    def range(self, found):
        start, end = self.offset(found["start"]), self.offset(found["end"])
        if start > end:
            raise Failure(f"逆さの範囲: {found}")
        return start, end

    def apply(self, edits):
        ranges = sorted((*self.range(edit["range"]), at) for at, edit in enumerate(edits))
        for (_, end, _), (start, _, _) in zip(ranges, ranges[1:]):
            if end > start:
                raise Failure(f"重なる編集: {edits}")
        output, last = [], 0
        for start, end, at in ranges:
            output += [self.text[last:start], edits[at]["newText"]]
            last = end
        return "".join([*output, self.text[last:]])


def ranges_in(value):
    """答えの中の、尋ねた文書の範囲。ほかの文書を指すもの（`uri` のあるもの）は含まない。"""
    if isinstance(value, list):
        for one in value:
            yield from ranges_in(one)
    elif isinstance(value, dict):
        if "start" in value and "end" in value:
            yield value
        elif "uri" not in value and "targetUri" not in value:
            for key, one in value.items():
                if key == "originSelectionRange" or key not in ("changes", "documentChanges", "data"):
                    yield from ranges_in(one)


def places_in(value):
    """答えの中の、`uri` と範囲の組。"""
    if isinstance(value, list):
        for one in value:
            yield from places_in(one)
    elif isinstance(value, dict):
        if "targetUri" in value:
            yield value["targetUri"], value["targetRange"]
            yield value["targetUri"], value["targetSelectionRange"]
        elif "uri" in value and "range" in value:
            yield value["uri"], value["range"]
        else:
            for key, one in value.items():
                if key != "data":
                    yield from places_in(one)


def edits_in(edit):
    """`WorkspaceEdit` の、URI ごとの編集。"""
    found = dict(edit.get("changes", {}))
    for change in edit.get("documentChanges", []):
        found.setdefault(change["textDocument"]["uri"], []).extend(change["edits"])
    return found


class Session:
    def __init__(self, seed, server, source, is_writable):
        self.random = random.Random(seed)
        self.executable = server
        self.root = source
        self.is_writable = is_writable
        self.log = []
        self.documents = {}
        # ディスクの上のファイルの内容。読むだけのディレクトリでも、見た目は同じ。
        self.stamp = 0
        self.is_ready = False
        self.slowest = (0, "")
        # 半分の回では、文書をほとんど壊さない。整形と名前の変更は、正しい文書でないと答えない。
        self.is_gentle = self.random.random() < 0.5
        # 答えの中身まで確かめた回数。
        self.checked = Counter()
        files = [
            path
            for path in self.walk(source)
            if path.suffix in LANGUAGES and path.stat().st_size <= LARGEST
        ]
        self.files = sorted(files)
        self.client = self.random.choice(list(CLIENTS))
        self.capabilities = CLIENTS[self.client]()
        self.params = {"processId": None, "rootUri": None, "capabilities": self.capabilities}
        self.kind = self.random.choice(["folder", "folder", "root", "none", "folders"])
        if self.random.random() < 0.5:
            self.params["locale"] = "ja"
        if self.kind == "root":
            self.params["rootUri"] = uri_of(source)
        elif self.kind != "none":
            inner = [path for path in sorted(source.iterdir()) if path.is_dir()]
            inner = [path for path in inner if not path.name.startswith(".")][:2]
            folders = [source, *inner] if self.kind == "folders" else [source]
            self.params["rootUri"] = uri_of(source)
            self.params["workspaceFolders"] = [
                {"uri": uri_of(folder), "name": folder.name} for folder in folders
            ]
        self.note(f"client={self.client} folders={self.kind}")
        self.server = Server(server, self.params)
        # 答えとともに届いた、利用者への知らせの数。
        self.noticed = 0
        self.checker = None
        self.is_utf8 = self.server.capabilities["positionEncoding"] == "utf-8"

    @staticmethod
    def walk(directory):
        for path in directory.iterdir():
            if path.is_symlink():
                continue
            if path.is_dir():
                if path.name not in ("node_modules", "vendor", "target") and path.name[0] != ".":
                    yield from Session.walk(path)
            else:
                yield path

    def note(self, line):
        self.log.append(line)

    # 文書。

    def open(self):
        """まだ開いていないファイルか、保存していない文書を開く。"""
        if self.random.random() < 0.15 or not self.files:
            language = self.random.choice(["graphql", "graphql", "typescript", "vue"])
            uri = f"untitled:Untitled-{len(self.log)}"
            text = "\n".join(self.random.choice(PIECES) for _ in range(self.random.randrange(8)))
        else:
            # 埋め込みのないコードばかりにならないように、何度か選び直す。
            for _ in range(8):
                path = self.random.choice(self.files)
                raw = self.on_disk(path)
                if LANGUAGES[path.suffix] == "graphql" or re.search("gql|graphql", raw or "", re.I):
                    break
            if raw is None:
                return
            uri, language, text = uri_of(path), LANGUAGES[path.suffix], raw
        if uri in self.documents:
            return
        document = Document(uri, language, text)
        self.documents[uri] = document
        self.stamp += 1
        self.note(f"open {uri}")
        self.did_open(self.server, document)

    @staticmethod
    def did_open(server, document):
        item = {"uri": document.uri, "languageId": document.language}
        item.update(version=document.version, text=document.text)
        server.notify("textDocument/didOpen", {"textDocument": item})

    @staticmethod
    def on_disk(path):
        try:
            return path.read_bytes().decode("utf-8", "replace")
        except OSError:
            return None

    def close(self, document):
        del self.documents[document.uri]
        self.stamp += 1
        self.note(f"close {document.uri}")
        self.server.notify("textDocument/didClose", {"textDocument": {"uri": document.uri}})

    def place(self, text):
        """カーソルを置ける所。半分は、名前の中か端にする。"""
        if self.random.random() < 0.6:
            start = self.random.randrange(len(text) + 1)
            name = re.compile(r"[A-Za-z_]\w*").search(text, start)
            if name:
                return self.random.randint(name.start(), name.end())
        offset = self.random.randrange(len(text) + 1)
        # 改行の `\r` の後ろには、カーソルを置けない。
        return offset - (text[offset - 1 : offset + 1] == "\r\n")

    def replacement(self, text):
        """変える範囲と、新しい内容。"""
        start = self.place(text)
        if self.is_gentle and self.random.random() < 0.97:
            # 空白とコメントと、名前の 1 文字。
            is_word = re.fullmatch(r"[a-z]\w", text[start - 1 : start + 1])
            start = start if is_word else text.rfind("\n", 0, start) + 1
            return start, start, "x" if is_word else self.random.choice(["\n", "  ", ",", "# é\n"])
        choice = self.random.randrange(10)
        if choice < 4:
            return start, start, self.random.choice(PIECES)
        if choice < 6:
            end = min(start + self.random.randint(1, 3), len(text))
            if choice == 5:
                end = min(start + self.random.randint(1, 200), len(text))
            return start, end + (text[end - 1 : end + 1] == "\r\n"), ""
        if choice == 6:
            line = text.rfind("\n", 0, start) + 1
            end = text.find("\n", start)
            end = len(text) if end < 0 else end + 1
            return line, line, text[line:end]
        if choice == 7:
            # 終わりを切り詰める。あとで続けられるように、まれにだけ。
            return (start if self.random.random() < 0.3 else len(text)), len(text), ""
        other = self.random.choice(list(self.documents.values())).text
        pasted = self.place(other)
        return start, start, other[pasted : pasted + self.random.randint(1, 300)]

    def edit(self, document):
        changes = []
        text = document.text
        for _ in range(self.random.choice([1, 1, 1, 2, 3])):
            if self.random.random() < 0.04:
                changes.append({"text": text})
                continue
            start, end, new = self.replacement(text)
            changes.append(
                {
                    "range": {
                        "start": position(text, start, self.is_utf8),
                        "end": position(text, end, self.is_utf8),
                    },
                    "text": new,
                }
            )
            text = text[:start] + new + text[end:]
        self.change(document, text, changes)

    def change(self, document, text, changes):
        document.text = text
        document.version += 1
        self.stamp += 1
        self.note(f"change {document.uri} {json.dumps(changes, ensure_ascii=False)[:300]}")
        identifier = {"uri": document.uri, "version": document.version}
        params = {"textDocument": identifier, "contentChanges": changes}
        self.server.notify("textDocument/didChange", params)

    def touch_disk(self):
        """ディスクの上のファイルを、書き換えるか消すか作る。"""
        path = self.random.choice(self.files)
        choice = self.random.randrange(4)
        text = self.on_disk(path)
        if choice == 0 and text is not None:
            path.unlink()
            kind = 3
        elif choice == 1:
            path = self.root / f"added{self.random.randrange(3)}.graphql"
            path.write_text(self.random.choice(PIECES) + "\n", "utf-8")
            kind = 1
        else:
            text = text or ""
            start, end, new = self.replacement(text) if self.documents else (0, 0, "type T")
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_bytes((text[:start] + new + text[end:]).encode("utf-8", "replace"))
            kind = 2
        self.stamp += 1
        self.note(f"disk {kind} {path}")
        changes = {"changes": [{"uri": uri_of(path), "type": kind}]}
        self.server.notify("workspace/didChangeWatchedFiles", changes)

    # 要求。

    def supports(self, name):
        capabilities = self.server.capabilities
        if name.startswith("semanticTokens"):
            return "semanticTokensProvider" in capabilities
        return name != "codeAction" or "codeActionProvider" in capabilities

    def params_of(self, name, document):
        text = document.text
        params = {"textDocument": {"uri": document.uri}}

        def at():
            return position(text, self.place(text), self.is_utf8)

        def between():
            ends = sorted([self.place(text), self.place(text)])
            return dict(zip(["start", "end"], (position(text, end, self.is_utf8) for end in ends)))

        if name in POINTED:
            params["position"] = at()
        if name == "references":
            params["context"] = {"includeDeclaration": self.random.random() < 0.5}
        elif name == "rename":
            params["newName"] = self.random.choice(["renamedName", "renamed", "a", "Query", "on", "é", "$b"])
        elif name == "completion" and self.random.random() < 0.3:
            params["context"] = {"triggerKind": 2, "triggerCharacter": " "}
        elif name == "selectionRange":
            params["positions"] = [at() for _ in range(self.random.randrange(4))]
        elif name in ("rangeFormatting", "semanticTokens/range"):
            params["range"] = between()
        elif name == "codeAction":
            params["range"] = between()
            params["context"] = {"diagnostics": []}
        if name in ("formatting", "rangeFormatting"):
            size = self.random.choice([0, 2, 4, 1_000_000_000])
            params["options"] = {"tabSize": size, "insertSpaces": self.random.random() < 0.8}
        return params

    def ask(self):
        """要求をいくつか続けて送り、答えを確かめる。間に編集や取り消しを挟むこともある。"""
        sent = []
        for _ in range(self.random.randint(1, 5)):
            if self.random.random() < 0.05 or not self.documents:
                query = self.random.choice(["", "u", "User", "id", "é", "a b"])
                number = self.server.send("workspace/symbol", {"query": query})
                sent.append((number, "symbol", None, self.stamp, None))
                continue
            document = self.random.choice(list(self.documents.values()))
            name = self.random.choice(POINTED + WHOLE + ["completion", "diagnostic"])
            if not self.supports(name):
                continue
            params = self.params_of(name, document)
            self.note(f"ask {name} {json.dumps(params, ensure_ascii=False)}")
            number = self.server.send(f"textDocument/{name}", params)
            sent.append((number, name, document, self.stamp, params))
            if self.random.random() < 0.1:
                self.server.notify("$/cancelRequest", {"id": number})
            if self.random.random() < 0.08:
                self.edit(document)
        for number, name, document, stamp, params in sent:
            self.noticed = self.server.notices
            answer, seconds = self.server.wait(number)
            if self.is_ready and seconds > self.slowest[0]:
                self.slowest = (seconds, name)
            if self.is_ready and seconds > LIMIT:
                raise Failure(f"{name} に {seconds:.2f} 秒かかった")
            self.is_ready |= name == "diagnostic"
            if stamp == self.stamp and "result" in answer:
                self.check(name, document, params, answer["result"])

    def text_of(self, uri):
        if uri in self.documents:
            return self.documents[uri].text
        path = path_of(uri)
        text = path and self.on_disk(path)
        if text is None:
            raise Failure(f"ないファイルを指す: {uri}")
        return text

    def check(self, name, document, params, result):
        texts = {}
        for uri, found in places_in(result):
            if uri not in texts:
                texts[uri] = Text(self.text_of(uri), self.is_utf8)
            texts[uri].range(found)
        if document is None or result is None:
            return
        text = Text(document.text, self.is_utf8)
        for found in ranges_in(result):
            text.range(found)
        if name == "foldingRange":
            lines = len(text.starts)
            for found in result:
                if not found["startLine"] <= found["endLine"] < lines:
                    raise Failure(f"文書の外の折りたたみ: {found}")
        elif name.startswith("semanticTokens"):
            self.check_tokens(text, result["data"])
        elif name == "selectionRange":
            self.check_selections(text, params["positions"], result)
        elif name == "completion":
            cursor = text.offset(params["position"])
            for item in result["items"]:
                start, end = text.range(item["textEdit"]["range"])
                if not start <= cursor <= end or "\n" in text.text[start:end]:
                    raise Failure(f"カーソルを含まない補完: {item}")
        elif name in ("formatting", "rangeFormatting"):
            self.check_formatted(name, document, params, text.apply(result))
        elif name == "rename":
            self.check_edited(name, document, params["newName"], edits_in(result))
        elif name == "codeAction":
            for action in result:
                self.check_edited(name, document, action["title"], edits_in(action["edit"]))

    def check_tokens(self, text, data):
        line = start = end = 0
        for at in range(0, len(data), 5):
            lines, columns, length, _, _ = data[at : at + 5]
            start = columns if lines else start + columns
            if at and not lines and start < end:
                raise Failure(f"重なる色分け: {line}:{start}")
            line += lines
            end = start + length
            ends = [{"line": line, "character": column} for column in (start, end)]
            name = text.text[slice(*text.range(dict(zip(["start", "end"], ends))))]
            if not name:
                raise Failure(f"空の色分け: {line}:{start}")

    @staticmethod
    def check_selections(text, positions, result):
        if len(positions) != len(result):
            raise Failure("selectionRange の答えの数が、位置の数と違う")
        for place, found in zip(positions, result):
            offset = text.offset(place)
            inner = (offset, offset)
            while found:
                start, end = text.range(found["range"])
                if not (start <= inner[0] and inner[1] <= end):
                    raise Failure(f"外側の範囲が内側を含まない: {place} {found}")
                inner = (start, end)
                found = found.get("parent")

    def errors(self, document):
        """文書だけを見たときの構文の誤り。"""
        if self.checker is None:
            params = {"processId": None, "rootUri": None, "capabilities": self.capabilities}
            self.checker = Server(self.executable, params)
        uri = f"untitled:check-{self.checker.last}"
        checked = Document(uri, document.language, document.text)
        self.did_open(self.checker, checked)
        identifier = {"textDocument": {"uri": uri}}
        items = self.checker.ask("textDocument/diagnostic", identifier)["items"]
        return checked, [item for item in items if item["code"] == "syntax"]

    def check_edited(self, name, document, title, edits):
        """編集を当て、関わる文書の誤りの数が増えないことを確かめてから、元に戻す。"""
        self.checked[name] += 1
        texts = {uri: self.text_of(uri) for uri in edits}
        edited = {uri: Text(texts[uri], self.is_utf8).apply(edits[uri]) for uri in edits}
        looked = {document.uri, *edits, *self.documents}
        before = self.codes(looked)
        self.note(f"{name} {title!r} {json.dumps(edits, ensure_ascii=False)[:2000]}")
        opened = [uri for uri in edits if uri not in self.documents]
        for uri in opened:
            language = LANGUAGES[path_of(uri).suffix]
            self.did_open(self.server, Document(uri, language, edited[uri]))
        for uri in edits.keys() - set(opened):
            self.change(self.documents[uri], edited[uri], [{"text": edited[uri]}])
        items = self.items(looked)
        after = self.counted(items)
        notices = self.server.notices - self.noticed
        self.noticed = self.server.notices
        def kinds(found):
            return Counter(code for code, _ in found.elements())

        # 直すと、その中に隠れていた別の誤りが出ることはある。
        is_broken = kinds(after)["syntax"] > kinds(before)["syntax"]
        is_worse = is_broken or name == "codeAction" and not before - after
        # 変えなかった所を知らせたときは、そこが誤りになってよい。
        # 知らない名前だったものは、新しい名前と同じなら、名前を変えたものを指すようになり、別の誤りに変わりうる。
        named = [(code, text) for code, text in (before - after).elements()
                 if code.startswith("unknown-") and f"`{title}`" in text]  # fmt: skip
        added = (kinds(after) - kinds(before)).total()
        is_worse |= name == "rename" and not notices and added > len(named)
        for uri in opened:
            self.server.notify("textDocument/didClose", {"textDocument": {"uri": uri}})
        for uri in edits.keys() - set(opened):
            self.change(self.documents[uri], texts[uri], [{"text": texts[uri]}])
        if is_worse and name == "rename" and not is_broken:
            # スキーマが揃っていると言えない間は、知らない名前でも、誤りに出ていない。
            places = self.unresolved(looked, title, edits)
            starts = [(uri, item["range"]["start"]) for uri, item in items]
            starts = [(uri, start["line"], start["character"]) for uri, start in starts]
            others = [item for item, start in zip(items, starts) if start not in places]
            is_worse = bool(kinds(self.counted(others)) - kinds(before))
        if is_worse:
            raise Failure(f"{name} で誤りが変わった: {title!r} {edits}\n前: {before}\n後: {after}")

    def unresolved(self, uris, name, edits):
        """文書 `uris` に元からある `name` のうち、何も指していないものの、編集 `edits` を当てた後の位置。"""
        found = set()
        for uri in uris:
            text = Text(self.text_of(uri), self.is_utf8)
            changed = [(*text.range(edit["range"]), edit["newText"]) for edit in edits.get(uri, [])]
            edited = text.apply(edits.get(uri, []))
            for match in re.finditer(rf"(?<!\w){re.escape(name)}(?!\w)", text.text, re.ASCII):
                at = match.start()
                if any(start < match.end() and at < end for start, end, _ in changed):
                    continue
                place = position(text.text, at, self.is_utf8)
                params = {"textDocument": {"uri": uri}, "position": place}
                if not self.server.ask("textDocument/definition", params):
                    at += sum(len(new) - (end - start) for start, end, new in changed if end <= at)
                    place = position(edited, at, self.is_utf8)
                    found.add((uri, place["line"], place["character"]))
        return found

    def items(self, uris):
        """文書 `uris` の誤りと、その文書。"""
        found = []
        for uri in uris:
            report = self.server.ask("textDocument/diagnostic", {"textDocument": {"uri": uri}})
            found += [(uri, item) for item in report["items"]]
        return found

    @staticmethod
    def counted(items):
        """誤りの、種類と文ごとの数。"""
        return Counter((item["code"], item["message"]) for _, item in items)

    def codes(self, uris):
        return self.counted(self.items(uris))

    def check_formatted(self, name, document, params, after):
        self.checked[name] += 1
        checked, errors = self.errors(Document(document.uri, document.language, after))
        if document.language == "graphql" and errors:
            raise Failure(f"整形で壊れた: {document.uri}\n{errors}\n{after}")
        if name == "formatting":
            again = {"textDocument": {"uri": checked.uri}, "options": params["options"]}
            again = self.checker.ask("textDocument/formatting", again)
            if again:
                raise Failure(f"2 度目の整形で変わる: {again}\n{after}")

    # 増分。

    def compare(self):
        """同じ内容を開き直したサーバーと、答えを比べる。"""
        self.note("compare")
        fresh = Server(self.executable, self.params)
        try:
            for document in self.documents.values():
                self.did_open(fresh, document)
            asked = [("workspace/symbol", {"query": query}) for query in ["", "a"]]
            for document in self.documents.values():
                for name in WHOLE + POINTED * 2:
                    if self.supports(name):
                        asked.append((f"textDocument/{name}", self.params_of(name, document)))
            for method, params in asked:
                answers = []
                for server in (self.server, fresh):
                    answer, _ = server.wait(server.send(method, params))
                    answer.pop("id")
                    answers.append(answer)
                if answers[0] != answers[1]:
                    raise Failure(
                        f"編集を重ねた後と、開き直したときで、答えが違う: {method} {params}\n"
                        + "\n".join(json.dumps(one, ensure_ascii=False)[:3000] for one in answers)
                    )
            fresh.finish()
        finally:
            fresh.kill()

    def run(self):
        for _ in range(2):
            self.open()
        for step in range(STEPS):
            choice = self.random.random()
            if not self.documents or choice < 0.04 and len(self.documents) < OPENED:
                self.open()
            elif choice < 0.06:
                self.close(self.random.choice(list(self.documents.values())))
            elif choice < 0.09 and self.is_writable and self.files:
                self.touch_disk()
            elif choice < 0.55:
                self.edit(self.random.choice(list(self.documents.values())))
            else:
                self.ask()
            if step == STEPS // 2:
                self.compare()
        self.compare()
        self.server.finish()
        if self.checker:
            self.checker.finish()

    def kill(self):
        self.server.kill()
        if self.checker:
            self.checker.kill()


def main():
    # 入れ子の深い答え（`selectionRange`）をたどる。
    sys.setrecursionlimit(10_000)
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("directories", nargs="*", type=Path)
    parser.add_argument("--seed", type=int, default=random.randrange(1_000_000))
    parser.add_argument("--count", type=int, help="回数。なければ --seconds まで続ける")
    parser.add_argument("--seconds", type=float, default=50)
    parser.add_argument("--server", default=default_server())
    parser.add_argument("--keep-going", action="store_true", help="誤りがあっても続ける")
    options = parser.parse_args()
    started, seed, failed, slowest = time.monotonic(), options.seed, 0, (0, "")
    checked = Counter()
    while (
        seed - options.seed < options.count
        if options.count
        else time.monotonic() - started < options.seconds
    ):
        with tempfile.TemporaryDirectory(prefix="gql-taso-lsp-fuzz-") as copied:
            if options.directories:
                source = options.directories[seed % len(options.directories)].resolve()
            else:
                fixtures = sorted(path for path in (ROOT / "tests/fixtures").iterdir() if path.is_dir())
                chosen = fixtures[seed % len(fixtures)]
                source = Path(copied).resolve() / chosen.name
                shutil.copytree(chosen, source)
            session = None
            try:
                session = Session(seed, options.server, source, not options.directories)
                session.run()
                slowest = max(slowest, session.slowest)
                checked += session.checked
            except Failure as failure:
                failed += 1
                log = session.log if session else []
                print(f"種 {seed}（{source}）: {failure}\n直前の操作:", *log[:1], *log[-12:], sep="\n  ")
                if not options.keep_going:
                    break
            finally:
                if session:
                    session.kill()
        seed += 1
    print(f"種 {options.seed} から {seed - options.seed} 回、誤り {failed}、最も遅い要求 {slowest}")
    print("中身まで確かめた答え:", dict(checked))
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
