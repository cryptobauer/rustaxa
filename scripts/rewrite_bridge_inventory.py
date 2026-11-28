#!/usr/bin/env python3
"""Parse Rust CXX declarations and concrete C++ bridge call syntax.

The inventory guard uses this helper instead of lexical identifier searches.
Inputs are repository source files or roots; outputs are sorted newline records.
Comments and string/character literals are removed before parsing, so prose,
forward declarations without a bridge qualifier, and unrelated same-named
functions do not establish a production bridge caller.
"""

from __future__ import annotations

import argparse
import os
import re
from pathlib import Path
from typing import Iterable


CPP_SUFFIXES = frozenset({".cc", ".cpp", ".h", ".hpp"})
CXX_ATTRIBUTE = re.compile(r"#\s*\[\s*cxx\s*::\s*bridge\b")


def strip_inactive_if_zero(source: str) -> str:
    """Blank code disabled by literal `#if 0` while preserving other branches.

    Other preprocessor conditions remain visible because they may be active in
    supported builds. Nested conditionals inside a disabled branch remain
    disabled; its `#else` branch becomes visible.
    """

    output: list[str] = []
    frames: list[tuple[bool, bool]] = []
    active = True
    for line in source.splitlines(keepends=True):
        directive = re.match(r"^\s*#\s*(if|ifdef|ifndef|else|elif|endif)\b(.*)", line)
        if directive:
            kind = directive.group(1)
            expression = directive.group(2).strip()
            if kind in {"if", "ifdef", "ifndef"}:
                literal_zero = kind == "if" and expression == "0"
                frames.append((active, literal_zero))
                active = active and not literal_zero
            elif kind in {"else", "elif"} and frames:
                parent_active, literal_zero = frames[-1]
                if literal_zero and kind == "elif":
                    active = parent_active and expression != "0"
                else:
                    active = parent_active
            elif kind == "endif" and frames:
                parent_active, _ = frames.pop()
                active = parent_active
            output.append("".join("\n" if c == "\n" else " " for c in line))
            continue
        output.append(line if active else "".join("\n" if c == "\n" else " " for c in line))
    return "".join(output)


def strip_comments_and_literals(source: str) -> str:
    """Return source code with comments and quoted literals replaced by spaces.

    Newlines are preserved so diagnostics and record paths stay stable. Nested
    block comments are supported for Rust; malformed trailing comments or
    literals consume the remaining input rather than exposing their contents as
    executable syntax.
    """

    source = strip_inactive_if_zero(source)
    output: list[str] = []
    index = 0
    block_depth = 0
    quote: str | None = None
    escaped = False
    raw_pattern = re.compile(r'(?:u8|u|U|L)?R"([^\s()\\]{0,16})\(')
    while index < len(source):
        current = source[index]
        following = source[index + 1] if index + 1 < len(source) else ""
        if block_depth:
            if current == "/" and following == "*":
                block_depth += 1
                output.extend((" ", " "))
                index += 2
                continue
            if current == "*" and following == "/":
                block_depth -= 1
                output.extend((" ", " "))
                index += 2
                continue
            output.append("\n" if current == "\n" else " ")
            index += 1
            continue
        if quote is not None:
            if current == "\n" and quote != "`":
                quote = None
                escaped = False
                output.append("\n")
                index += 1
                continue
            output.append("\n" if current == "\n" else " ")
            if escaped:
                escaped = False
            elif current == "\\":
                escaped = True
            elif current == quote:
                quote = None
            index += 1
            continue
        if current == "/" and following == "/":
            while index < len(source) and source[index] != "\n":
                output.append(" ")
                index += 1
            continue
        if current == "/" and following == "*":
            block_depth = 1
            output.extend((" ", " "))
            index += 2
            continue
        if raw := raw_pattern.match(source, index):
            closing = ")" + raw.group(1) + '"'
            end = source.find(closing, raw.end())
            end = len(source) if end < 0 else end + len(closing)
            output.extend("\n" if c == "\n" else " " for c in source[index:end])
            index = end
            continue
        if current in {'"', "'", "`"}:
            quote = current
            output.append(" ")
            index += 1
            continue
        output.append(current)
        index += 1
    return "".join(output)


def rust_code(source: str, *, preserve_abi: bool = False) -> str:
    """Mask Rust literals and comments without changing source positions."""
    output = list(source)
    literals: list[tuple[int, int]] = []
    raw_pattern = re.compile(r'(?:br|r)(#*)"')
    char_pattern = re.compile(r"'(?:[^'\\\n]|\\(?:u\{[0-9a-fA-F_]+\}|x[0-9a-fA-F]{2}|.))'")
    index = 0
    while index < len(source):
        start = index
        if source.startswith("//", index):
            end = source.find("\n", index)
            index = len(source) if end < 0 else end
        elif source.startswith("/*", index):
            index += 2
            depth = 1
            while index < len(source) and depth:
                if source.startswith("/*", index):
                    depth += 1
                    index += 2
                elif source.startswith("*/", index):
                    depth -= 1
                    index += 2
                else:
                    index += 1
            if depth:
                raise ValueError("unclosed Rust block comment")
        elif raw := raw_pattern.match(source, index):
            closing = '"' + raw.group(1)
            end = source.find(closing, raw.end())
            if end < 0:
                raise ValueError("unclosed Rust raw string")
            index = end + len(closing)
            literals.append((start, index))
        elif source[index] == '"':
            index += 1
            while index < len(source):
                if source[index] == "\\":
                    index += 2
                elif source[index] == '"':
                    index += 1
                    break
                else:
                    index += 1
            else:
                raise ValueError("unclosed Rust string")
            literals.append((start, index))
        elif source[index] == "'" and (char := char_pattern.match(source, index)):
            index = char.end()
        else:
            index += 1
            continue
        output[start:index] = ["\n" if c == "\n" else " " for c in source[start:index]]
    if preserve_abi:
        masked = "".join(output)
        for start, end in literals:
            if re.search(r"\bextern\s*$", masked[:start]):
                literal = source[start:end]
                if literal in {'"Rust"', '"C++"'}:
                    output[start:end] = literal
                else:
                    output[start] = "?"
    return "".join(output)


def block_end(source: str, opening: int) -> int:
    depth = 0
    for index in range(opening, len(source)):
        if source[index] == "{":
            depth += 1
        elif source[index] == "}":
            depth -= 1
            if depth == 0:
                return index
    raise ValueError("CXX block braces are unbalanced")


def cxx_module(source: str) -> str:
    """Return the stripped bodies of all CXX bridge modules.

    Module boundaries are brace-matched after comments and literals are
    removed. Missing markers or unbalanced braces fail closed. Joining the
    bodies lets one inventory source concatenate independently generated CXX
    translation units without hiding later declarations.
    """

    stripped = rust_code(source, preserve_abi=True)
    bodies: list[str] = []
    cursor = 0
    while marker := CXX_ATTRIBUTE.search(stripped, cursor):
        opening = stripped.find("{", marker.end())
        if opening < 0:
            raise ValueError("CXX bridge module opening brace is missing")
        depth = 0
        for index in range(opening, len(stripped)):
            if stripped[index] == "{":
                depth += 1
            elif stripped[index] == "}":
                depth -= 1
                if depth == 0:
                    bodies.append(stripped[opening + 1 : index])
                    cursor = index + 1
                    break
        else:
            raise ValueError("CXX bridge module braces are unbalanced")
    if not bodies:
        raise ValueError("CXX bridge marker is missing")
    return "\n".join(bodies)


def ffi_functions(module: str, language: str = "Rust") -> list[tuple[str, str]]:
    """Return the declarations implemented in the selected language.

    Declarations are collected through their terminating semicolon, preserving
    overloads as separate records. A missing semicolon is a hard parse error.
    """

    records: list[tuple[str, str]] = []
    cursor = 0
    for extern in re.finditer(r"\bextern\b", module):
        if extern.start() < cursor:
            continue
        abi = re.match(r'extern\s+"(Rust|C\+\+)"\s*\{', module[extern.start():])
        if abi is None:
            raise ValueError("unsupported or malformed CXX extern ABI")
        opening = extern.start() + abi.end() - 1
        closing = block_end(module, opening)
        cursor = closing + 1
        if abi.group(1) != language:
            continue
        body = module[opening + 1:closing]
        pattern = re.compile(
            r"\b(?:pub\s+)?(?:unsafe\s+)?(?P<keyword>fn)\s+([A-Za-z_]\w*)"
            r"\s*(?:<[^{};()]*>)?\s*\("
        )
        position = 0
        recognized = set()
        for match in pattern.finditer(body):
            if match.start() < position:
                continue
            if body[:match.start()].count("{") != body[:match.start()].count("}"):
                raise ValueError("nested CXX Rust function declaration")
            recognized.add(match.start("keyword"))
            round_depth = square_depth = 0
            for index in range(match.end() - 1, len(body)):
                if index > match.end() and re.compile(r"\bfn\b").match(body, index):
                    raise ValueError("CXX function has no terminating semicolon")
                character = body[index]
                if character == "(":
                    round_depth += 1
                elif character == ")":
                    round_depth -= 1
                elif character == "[":
                    square_depth += 1
                elif character == "]":
                    square_depth -= 1
                elif character in "{}" or round_depth < 0 or square_depth < 0:
                    raise ValueError("invalid CXX Rust function declaration")
                elif character == ";" and round_depth == square_depth == 0:
                    records.append((match.group(2), body[match.start():index + 1]))
                    position = index + 1
                    break
            else:
                raise ValueError(f"CXX function {match.group(2)} has no terminating semicolon")
        if recognized != {token.start() for token in re.finditer(r"\bfn\b", body)}:
            raise ValueError("unsupported CXX Rust function declaration")
    return records


def safe_scan_path(path: Path) -> None:
    if "AI.md" in path.parts or ".." in path.parts:
        raise ValueError("excluded scan path")
    current = Path(path.anchor) if path.is_absolute() else Path(".")
    for part in path.parts:
        if part in (path.anchor, "."):
            continue
        current = current / part
        if current.is_symlink():
            raise ValueError(f"symlink scan path is not supported: {current}")


def cpp_files(roots: Iterable[Path]) -> Iterable[Path]:
    """Yield source/header files below roots in stable path order."""

    files: set[Path] = set()
    for root in roots:
        if "AI.md" in root.parts:
            continue
        safe_scan_path(root)
        if not root.exists():
            continue
        if root.is_file() and root.suffix in CPP_SUFFIXES:
            files.add(root)
        elif root.is_dir():
            for directory, subdirs, names in os.walk(root, followlinks=False):
                subdirs[:] = [name for name in subdirs if name != "AI.md"]
                for name in (*subdirs, *names):
                    if name != "AI.md" and Path(name).suffix in CPP_SUFFIXES:
                        candidate = Path(directory) / name
                        safe_scan_path(candidate)
                        files.add(candidate)
    yield from sorted(files)


def ffi_method_receivers(module: str) -> dict[str, str]:
    """Return generated C++ method names mapped to opaque receiver types."""

    receivers: dict[str, str] = {}
    receiver_pattern = re.compile(r"\bself\s*:\s*&(?:mut\s+)?([A-Za-z_]\w*)")
    for name, declaration in ffi_functions(module):
        receiver = receiver_pattern.search(declaration)
        if receiver:
            receivers[name] = receiver.group(1)
    return receivers


def cpp_bridge_calls(source: str) -> tuple[list[tuple[str, int]], list[tuple[str, int]]]:
    """Return bridge-shaped free-function and method-call candidates with offsets.

    Free functions must use the `rustaxa::name(` form. Methods must use
    `.name(` or `->name(`. Ordinary declarations and unqualified calls do not
    count, and comments/literals/inactive `#if 0` regions are removed.
    """

    stripped = strip_comments_and_literals(source)
    free_calls = [
        (match.group(1), match.start(1))
        for match in re.finditer(r"\brustaxa\s*::\s*([A-Za-z_]\w*)\s*\(", stripped)
    ]
    method_calls = [
        (match.group(1), match.start(1))
        for match in re.finditer(r"(?:\.|->)\s*([A-Za-z_]\w*)\s*\(", stripped)
    ]
    return free_calls, method_calls


def include_context(
    path: Path,
    source: str,
    files_by_name: dict[str, list[Path]],
) -> str:
    """Return source plus recursively included repository headers.

    Transitive header context proves that an opaque CXX receiver type is in
    scope for wrapper implementations while avoiding an unrelated same-named
    method elsewhere in the tree. Ambiguous overlay/upstream include suffixes
    are included conservatively.
    """

    context: list[str] = []
    pending: list[tuple[Path, str]] = [(path, source)]
    visited: set[Path] = set()
    while pending:
        current_path, current_source = pending.pop()
        if current_path in visited:
            continue
        visited.add(current_path)
        context.append(current_source)
        includes = re.findall(r'(?m)^\s*#\s*include\s*[<"]([^>"]+)[>"]', current_source)
        for include in includes:
            for match in files_by_name.get(Path(include).name, []):
                if match.as_posix().endswith(include) and match not in visited:
                    pending.append(
                        (match, match.read_text(encoding="utf-8", errors="replace"))
                    )
    return "\n".join(context)



def rust_modules(path: Path) -> list[str]:
    """Inventory top-level external modules, including explicit path attributes.

    Only simple local .rs filenames are supported by this audit. Unsupported
    paths fail closed instead of escaping the audited source directory.
    """
    source = path.read_text(encoding="utf-8")
    stripped = rust_code(source)
    pattern = re.compile(
        r"(?m)^[ \t]*(?P<attrs>(?:\#\s*\[[^\]]*\]\s*)*)"
        r"(?:pub(?:\s*\([^)]*\))?\s+)?mod\s+(?P<name>[a-z0-9_]+)\s*;"
    )
    depths = [0] * (len(stripped) + 1)
    depth = 0
    for i, char in enumerate(stripped):
        depths[i] = depth
        if char == "{":
            depth += 1
        elif char == "}":
            depth -= 1
            if depth < 0:
                raise ValueError("unbalanced Rust module braces")
    if depth:
        raise ValueError("unbalanced Rust module braces")
    records = set()
    for match in pattern.finditer(stripped):
        if depths[match.start()] != 0:
            continue
        attrs_start, attrs_end = match.span("attrs")
        attrs_stripped = stripped[attrs_start:attrs_end]
        attrs_source = source[attrs_start:attrs_end]
        path_attributes = list(re.finditer(r"#\s*\[\s*path\b[^\]]*\]", attrs_stripped))
        if len(path_attributes) > 1:
            raise ValueError("duplicate Rust path attributes")
        # A path nested inside cfg_attr or another unsupported attribute must
        # not silently fall back to the module-name filename.
        path_tokens = list(re.finditer(r"\bpath\s*=", attrs_stripped))
        if len(path_tokens) != len(path_attributes):
            raise ValueError("unsupported conditional Rust path attribute")
        filename = match.group("name") + ".rs"
        if path_attributes:
            attribute = path_attributes[0]
            raw = attrs_source[attribute.start():attribute.end()]
            parsed = re.fullmatch(r'#\s*\[\s*path\s*=\s*"([a-z0-9_]+\.rs)"\s*\]', raw)
            if not parsed:
                raise ValueError("unsupported Rust path attribute")
            filename = parsed.group(1)
        module_file = path.parent / filename
        if module_file.is_symlink():
            raise ValueError(f"Rust module file is a symlink: {filename}")
        if not module_file.is_file():
            raise ValueError(f"Rust module file missing: {filename}")
        record = f"rust/crates/rustaxa-bridge/src/{filename}"
        if record in records:
            raise ValueError(f"duplicate Rust module file: {filename}")
        records.add(record)
    return sorted(records)


def cxx_sources(path: Path) -> str:
    """Collect validated bridge modules from the crate module declarations."""
    paths = [path, *(path.parent / Path(record).name for record in rust_modules(path))]
    sources = []
    for module_path in paths:
        safe_scan_path(module_path)
        source = module_path.read_text(encoding="utf-8")
        if CXX_ATTRIBUTE.search(rust_code(source)):
            ffi_functions(cxx_module(source))
            sources.append(source)
    if not sources:
        raise ValueError("CXX bridge marker is missing")
    return "\n".join(sources)


def cpp_consumers(roots: Iterable[Path]) -> list[str]:
    """Find active generated bridge header includes, once per source file."""
    records = []
    header = re.compile(r'\s*[<"]rustaxa-bridge/(?:src/)?[a-zA-Z_][a-zA-Z0-9_]*\.rs\.h[>"]')
    for path in cpp_files(roots):
        source = path.read_text(encoding="utf-8")
        masked = strip_comments_and_literals(source)
        for directive in re.finditer(r"(?m)^[ \t]*#[ \t]*include\b", masked):
            if header.match(source, directive.end()):
                records.append(path.as_posix())
                break
    return sorted(records)


def main() -> None:
    """Parse CLI arguments and emit the requested deterministic inventory."""

    parser = argparse.ArgumentParser()
    parser.add_argument(
        "mode",
        choices=(
            "rust-modules",
            "cxx-sources",
            "cpp-consumers",
            "ffi-functions",
            "ffi-function-count",
            "ffi-callback-count",
            "ffi-carriers",
            "ffi-handles",
            "ffi-factories",
            "cpp-calls",
            "cpp-call-sites",
        ),
    )
    parser.add_argument("--ffi", type=Path)
    parser.add_argument("paths", nargs="+", type=Path)
    args = parser.parse_args()
    if any("AI.md" in path.parts for path in args.paths) or (
        args.ffi is not None and "AI.md" in args.ffi.parts
    ):
        parser.error("excluded path component")
    for path in (*args.paths, *((args.ffi,) if args.ffi is not None else ())):
        safe_scan_path(path)

    if args.mode == "cpp-consumers":
        for record in cpp_consumers(args.paths):
            print(record)
        return

    if args.mode == "cxx-sources":
        if len(args.paths) != 1:
            parser.error("cxx-sources accepts exactly one crate root")
        print(cxx_sources(args.paths[0]))
        return

    if args.mode == "rust-modules":
        if len(args.paths) != 1:
            parser.error("rust-modules accepts exactly one Rust source")
        print("\n".join(rust_modules(args.paths[0])))
        return

    if args.mode.startswith("ffi-"):
        if len(args.paths) != 1:
            parser.error(f"{args.mode} accepts exactly one FFI source")
        module = cxx_module(args.paths[0].read_text(encoding="utf-8"))
        functions = ffi_functions(module)
        if args.mode == "ffi-functions":
            print("\n".join(sorted({name for name, _ in functions})))
        elif args.mode == "ffi-function-count":
            print(len(functions))
        elif args.mode == "ffi-callback-count":
            print(len(ffi_functions(module, "C++")))
        elif args.mode == "ffi-carriers":
            names = re.findall(r"(?m)^\s*(?:struct|enum)\s+([A-Za-z_]\w*)\b", module)
            print("\n".join(sorted(set(names))))
        elif args.mode == "ffi-handles":
            names = re.findall(r'(?m)^\s*type\s+([A-Za-z_]\w*)\s*;', module)
            print("\n".join(sorted(set(names))))
        else:
            factories = {name for name, declaration in functions if re.search(r"->[^;]*\bBox\s*<", declaration)}
            print("\n".join(sorted(factories)))
        return

    if args.ffi is None:
        parser.error(f"{args.mode} requires --ffi")
    module = cxx_module(args.ffi.read_text(encoding="utf-8"))
    exported_functions = {name for name, _ in ffi_functions(module)}
    method_receivers = ffi_method_receivers(module)
    files = list(cpp_files(args.paths))
    files_by_name: dict[str, list[Path]] = {}
    for path in files:
        files_by_name.setdefault(path.name, []).append(path)
    records: set[str] = set()
    for path in files:
        source = path.read_text(encoding="utf-8", errors="replace")
        free_candidates, method_candidates = cpp_bridge_calls(source)
        accepted: list[tuple[str, int]] = [
            candidate for candidate in free_candidates if candidate[0] in exported_functions
        ]
        context = strip_comments_and_literals(include_context(path, source, files_by_name))
        for name, offset in method_candidates:
            if name not in method_receivers:
                continue
            if re.search(rf"\b{re.escape(method_receivers[name])}\b", context):
                accepted.append((name, offset))
        if args.mode == "cpp-calls":
            records.update(name for name, _ in accepted)
        else:
            for name, offset in accepted:
                line = source.count("\n", 0, offset) + 1
                prior_newline = source.rfind("\n", 0, offset)
                column = offset - prior_newline
                records.add(f"{name}\t{path.as_posix()}\t{line}\t{column}")
    print("\n".join(sorted(records)))


if __name__ == "__main__":
    main()
