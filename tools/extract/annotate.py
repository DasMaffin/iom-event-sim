"""Readable disassembly of YYC-compiled GML functions, for working out game logic by hand.

usage: python tools/extract/annotate.py <function name> [more names...]
Writes _extract/ann/<name>.txt: ARM64 with field names, string/number constants, decoded
inline doubles and named calls (GML scripts, runtime built-ins) next to each instruction.
Lines that are pure bookkeeping (RValue freeing, stack-trace line numbers) are dropped.
"""
import os
import re
import struct
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from capstone.arm64 import ARM64_OP_FP, ARM64_OP_IMM, ARM64_OP_MEM  # noqa: E402
from yyc import YYC, decode_number  # noqa: E402

ROOT = os.path.abspath(os.path.join(os.path.dirname(__file__), '..', '..'))
WORK = os.path.join(ROOT, '_extract')

NOISE_CALLS = ('FREE_RValue', 'PushContextStack', 'PopContextStack', '__stack_chk_fail',
               'YYRValueD2', '__cxa_guard')


def short(name):
    if not name:
        return None
    m = re.search(r'gml_(?:Script|Object|GlobalScript)_(\w+?)(?:P9C|$)', name)
    if m:
        return 'gml:' + m.group(1)
    m = re.match(r'_Z\d+(\w+?)(?:P\d|R\d|P|R|i|d|v|b|PK|$)', name)
    if m:
        return m.group(1)
    if name.startswith('_ZN8YYRValue'):
        return 'YYRValue::' + {'aSERKS_': 'operator=', 'aSEPKS_': 'operator=(ptr)'}.get(name[12:], name[12:])
    return name


def annotate(y, func):
    names = y.find(rf'gml_Script_{func}P9C')
    if not names:
        raise SystemExit(f'no function {func}')
    regs, out = {}, []
    for i in y.disasm(names[0]):
        m, ops = i.mnemonic, i.operands
        note = ''
        if m == 'adrp':
            regs[ops[0].reg] = ops[1].imm
        elif m == 'add' and len(ops) == 3 and ops[2].type == ARM64_OP_IMM and ops[1].reg in regs:
            v = regs[ops[1].reg] + ops[2].imm
            regs[ops[0].reg] = v
            if v in y.consts:
                note = repr(y.consts[v])
            elif v in y.rel and isinstance(y.rel[v], str):
                note = '&' + y.rel[v]
            elif y.cstr(v) and len(y.cstr(v)) > 2:
                note = 'c"' + y.cstr(v)[:60] + '"'
        elif m in ('ldr', 'ldur') and len(ops) == 2 and ops[1].type == ARM64_OP_MEM and ops[1].mem.base in regs:
            v = regs[ops[1].mem.base] + ops[1].mem.disp
            r = y.rel.get(v)
            if i.op_str.startswith('d'):
                o = y.v2o(v)
                note = '= %r' % struct.unpack('<d', y.data[o:o + 8])[0]
            elif isinstance(r, str):
                if r.startswith('gs_const'):
                    note = f'{r} = {y.gs_const(r)}'
                else:
                    note = short(r) if 'gml_' in r else r
            regs.pop(ops[0].reg, None)
        elif m in ('mov', 'movz', 'movn') and len(ops) == 2 and ops[1].type == ARM64_OP_IMM:
            regs[('imm', ops[0].reg)] = ops[1].imm & 0xffffffffffffffff
            v = regs[('imm', ops[0].reg)]
            if v > 0xffffffff:
                d = decode_number(v)
                note = f'= {d[1]}' if d[0] == 'num' else f'= ref type{d[1]} #{d[2]}'
        elif m == 'movk' and ('imm', ops[0].reg) in regs:
            sh = ops[1].shift.value if ops[1].shift.type else 0
            v = (regs[('imm', ops[0].reg)] & ~(0xffff << sh)) | (ops[1].imm << sh)
            regs[('imm', ops[0].reg)] = v
            if sh >= 32:
                d = decode_number(v)
                note = f'= {d[1]}' if d[0] == 'num' else f'= ref type{d[1]} #{d[2]}'
        elif m == 'fmov' and len(ops) == 2 and ops[1].type == ARM64_OP_FP:
            note = f'= {ops[1].fp}'
        elif m in ('bl', 'b') and ops[0].type == ARM64_OP_IMM:
            nm = y.callee(ops[0].imm)
            if nm:
                s = short(nm)
                if any(n in nm for n in NOISE_CALLS):
                    continue
                note = 'CALL ' + s
        elif m == 'mov' and re.match(r'w\d+, #0x[0-9a-f]+$', i.op_str) and i.address and False:
            pass
        # drop stack-trace line bookkeeping: mov wN,#line ; str wN,[sp,#..]
        out.append(f'{i.address:x}: {m:7} {i.op_str:38} {note}'.rstrip())
    return out


def main():
    y = YYC(os.path.join(WORK, 'libyoyo.so'))
    y.build_consts(os.path.join(WORK, 'cache', 'consts.json'))
    os.makedirs(os.path.join(WORK, 'ann'), exist_ok=True)
    for f in sys.argv[1:]:
        lines = annotate(y, f)
        with open(os.path.join(WORK, 'ann', f'{f}.txt'), 'w', encoding='utf-8') as fh:
            fh.write('\n'.join(lines))
        print(f, len(lines))


if __name__ == '__main__':
    main()
