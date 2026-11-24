"""Regenerate the checked-in ctypes signatures from the public C header."""
import json
import re
from pathlib import Path
import subprocess


root = Path(__file__).resolve().parents[1]
header = root.parent / "c" / "include" / "teleoperator.h"
clang = subprocess.run(["clang", "-x", "c", "-std=c11", "-Xclang", "-ast-dump=json",
                        "-fsyntax-only", str(header)], check=True, text=True, stdout=subprocess.PIPE)
nodes = json.loads(clang.stdout)["inner"]
primitives = {"uint8_t": "C.c_uint8", "uint16_t": "C.c_uint16", "uint32_t": "C.c_uint32",
              "uint64_t": "C.c_uint64", "int32_t": "C.c_int32", "int64_t": "C.c_int64",
              "size_t": "C.c_size_t", "uintptr_t": "C.c_size_t", "float": "C.c_float",
              "double": "C.c_double", "void": "None", "bool": "C.c_bool", "_Bool": "C.c_bool"}


def ctype(name):
    name = name.replace("const ", "").replace("struct ", "").strip()
    if name == "void *":
        return "C.c_void_p"
    if name.endswith("*"):
        return f"C.POINTER({ctype(name[:-1])})"
    if name.startswith("Tp"):
        return name
    return primitives[name]


lines = ['"""Generated from teleoperator.h with tools/generate_abi.py."""', "import ctypes as C", ""]
records = {n["name"]: n for n in nodes if n["kind"] == "RecordDecl" and n.get("name", "").startswith("Tp")}
for name in records:
    lines.extend([f"class {name}(C.Structure):", "    pass", ""])
for name, node in records.items():
    fields = [f for f in node.get("inner", []) if f["kind"] == "FieldDecl"]
    if fields:
        lines.append(f"{name}._fields_ = [")
        for f in fields:
            lines.append(f'    ("{f["name"]}", {ctype(f["type"]["qualType"])}),')
        lines.extend(["]", ""])

for n in nodes:
    if n["kind"] == "TypedefDecl" and n["name"].startswith("Tp"):
        signature = re.fullmatch(r"(.+) \(\*\)\((.*)\)", n["type"]["qualType"])
        if signature:
            ret, args = signature.groups()
            types = [ctype(ret)] + [ctype(arg) for arg in args.split(",")]
            lines.extend([f"{n['name']} = C.CFUNCTYPE({', '.join(types)})", ""])
lines.extend(["def configure(lib):", '    """Set every argument and result width before using the library."""'])
for n in nodes:
    if n["kind"] != "FunctionDecl" or not n["name"].startswith("tp_"):
        continue
    ret = n["type"]["qualType"].split("(")[0].strip()
    args = [ctype(p["type"]["qualType"]) for p in n.get("inner", []) if p["kind"] == "ParmVarDecl"]
    lines.extend([f"    lib.{n['name']}.argtypes = [{', '.join(args)}]",
                  f"    lib.{n['name']}.restype = {ctype(ret)}"])
(root / "teleoperator" / "_abi.py").write_text("\n".join(lines) + "\n")
