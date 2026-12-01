"""Rough pseudo-code for YYC-compiled GML functions, for reading game logic by hand.

usage: python tools/extract/pseudo.py <function name> [more names...]
Writes _extract/pseudo/<name>.txt. Follows values through the stack RValue slots and prints
field reads/writes, arithmetic, calls and branches as expressions. Control flow is linear (the
slot state is not split at branches), so read it with the branch lines in mind and check
anything surprising against _extract/ann/ (annotate.py).
"""
import os
import re
import struct
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from capstone.arm64 import ARM64_OP_FP, ARM64_OP_IMM, ARM64_OP_MEM, ARM64_OP_REG  # noqa: E402
from yyc import YYC, decode_number  # noqa: E402

ROOT = os.path.abspath(os.path.join(os.path.dirname(__file__), '..', '..'))
WORK = os.path.join(ROOT, '_extract')
NOARR = 0x80000000
OPS = {'pLE': '+', 'mIE': '-', 'mLE': '*', 'dVE': '/', 'rME': '%', 'aNE': '&', 'oRE': '|', 'eOE': '^'}
BIN = {'pl': '+', 'mi': '-', 'ml': '*', 'dv': '/', 'rm': '%'}


def num(v):
    if isinstance(v, float):
        return ('%r' % v).removesuffix('.0') if v == v else 'nan'
    return str(v)


def cut(s, n=160):
    s = str(s)
    return s if len(s) <= n else s[:n] + '…'


class Pseudo:
    def __init__(self, y):
        self.y = y

    def regname(self, r):
        n = self.i.reg_name(r)
        if n in ('sp', 'wsp'):
            return 'sp'
        if n in ('xzr', 'wzr'):
            return 'zr'
        if n == 'fp':
            return 'x29'
        if n == 'lr':
            return 'x30'
        return ('x' + n[1:]) if n[0] in 'xw' else ('d' + n[1:])

    def get(self, r):
        n = self.regname(r)
        if n == 'sp':
            return ('sp', 0)
        if n == 'zr':
            return ('imm', 0)
        return self.R.get(n)

    def setr(self, r, v):
        self.R[self.regname(r)] = v

    def deref(self, p):
        if p is None:
            return '?'
        k = p[0]
        if k == 'sp':
            return self.S.get(p[1], f'[{p[1]:#x}]')
        if k == 'argp':
            return f'arg{p[1]}'
        if k in ('const', 'ptr', 'expr'):
            return p[1]
        if k == 'self':
            return 'self'
        return f'?{p}'

    def obj(self, p):
        """Description of the instance a pointer register stands for."""
        if p is None:
            return '?'
        if p[0] == 'val':
            return self.S.get(p[1], f'[{p[1]:#x}]')
        if p[0] in ('self', 'other'):
            return p[0]
        return self.deref(p)

    def value_of(self, v):
        """A scalar register value as text."""
        if v is None:
            return '?'
        k = v[0]
        if k == 'imm':
            x = v[1] & 0xffffffffffffffff
            if x > 0xffffffff:
                d = decode_number(x)
                return num(d[1]) if d[0] == 'num' else f'ref{d[1]}#{d[2]}'
            return str(x if x < 0x80000000 else x - (1 << 32) if x <= 0xffffffff else x)
        if k == 'expr':
            return v[1]
        if k == 'val':
            return self.S.get(v[1], f'[{v[1]:#x}]')
        return self.deref(v)

    def mem_base(self, m):
        base = self.get(m.base) if m.base else None
        return base, m.disp

    def emit(self, s):
        self.out.append(f'{self.i.address:x}: {s}')

    def run(self, func):
        y = self.y
        names = y.find(rf'gml_Script_{func}P9C') or y.find(rf'{func}P9C')
        if not names:
            raise SystemExit(f'no function {func}')
        insns = list(y.disasm(names[0]))
        targets = set()
        for i in insns:
            if (i.mnemonic.startswith('b') or i.mnemonic in ('cbz', 'cbnz', 'tbz', 'tbnz')) and i.operands \
                    and i.operands[-1].type == ARM64_OP_IMM and i.mnemonic not in ('bl', 'blr'):
                targets.add(i.operands[-1].imm)
        self.R = {'x0': ('self',), 'x1': ('other',), 'x2': ('sp', 'result'), 'x4': ('args',)}
        self.S, self.P, self.out = {}, {}, []
        last_cmp, after_tst = None, False
        self.snap, fallthrough = {}, True
        for i in insns:
            self.i = i
            if i.address in targets:
                self.out.append(f'L{i.address:x}:')
                if not fallthrough and i.address in self.snap:
                    self.R = dict(self.snap[i.address][1])
            fallthrough = i.mnemonic not in ('b', 'ret', 'br')
            if (i.mnemonic.startswith('b') or i.mnemonic in ('cbz', 'cbnz', 'tbz', 'tbnz')) \
                    and i.mnemonic not in ('bl', 'blr', 'br') and i.operands \
                    and i.operands[-1].type == ARM64_OP_IMM:
                t = i.operands[-1].imm
                known = sum(v is not None for v in self.R.values())
                if t not in self.snap or known > self.snap[t][0]:
                    self.snap[t] = (known, dict(self.R))
            m, ops = i.mnemonic, i.operands
            try:
                last_cmp, after_tst = self.step(i, m, ops, last_cmp, after_tst)
            except Exception as e:  # keep going; mark the spot
                self.emit(f'!! {m} {i.op_str}: {e}')
        return self.out

    def step(self, i, m, ops, last_cmp, after_tst):
        y = self.y
        tst = False
        if m == 'adrp':
            prev = self.get(ops[0].reg)
            self.setr(ops[0].reg, ('addr', ops[1].imm, prev if prev and prev[0] == 'argp' else None))
        elif m in ('add', 'sub') and len(ops) == 3 and ops[2].type == ARM64_OP_IMM:
            b = self.get(ops[1].reg)
            k = ops[2].imm if m == 'add' else -ops[2].imm
            if self.regname(ops[0].reg) == 'sp' and self.regname(ops[1].reg) == 'sp':
                # the frame moves: everything pointing into it is now further from sp
                for r, v in list(self.R.items()):
                    if v and v[0] == 'sp' and isinstance(v[1], int):
                        self.R[r] = ('sp', v[1] - k)
                self.S = {o - k: v for o, v in self.S.items()}
                self.P = {o - k: v for o, v in self.P.items()}
                return last_cmp, False
            if b and b[0] == 'sp' and isinstance(b[1], int):
                self.setr(ops[0].reg, ('sp', b[1] + k))
            elif b and b[0] == 'addr':
                va = b[1] + k
                if va in y.consts:
                    self.setr(ops[0].reg, ('const', repr(y.consts[va])))
                else:
                    self.setr(ops[0].reg, ('addr', va))
            elif b and b[0] == 'args':
                self.setr(ops[0].reg, ('argsoff', k))
            else:
                self.setr(ops[0].reg, ('expr', f'({self.value_of(b)} {"+" if k >= 0 else "-"} {abs(k)})'))
        elif m in ('add', 'sub', 'mul', 'sdiv', 'udiv', 'and', 'orr', 'eor', 'lsl', 'asr', 'lsr') and len(ops) == 3:
            a = self.value_of(self.get(ops[1].reg))
            b = self.value_of(self.get(ops[2].reg)) if ops[2].type == ARM64_OP_REG else str(ops[2].imm)
            sym = {'add': '+', 'sub': '-', 'mul': '*', 'sdiv': '/', 'udiv': '/', 'and': '&', 'orr': '|',
                   'eor': '^', 'lsl': '<<', 'asr': '>>', 'lsr': '>>'}[m]
            self.setr(ops[0].reg, ('expr', f'({a} {sym} {b})'))
        elif m in ('mov', 'movz', 'movn') and len(ops) == 2:
            if ops[1].type == ARM64_OP_IMM:
                self.setr(ops[0].reg, ('imm', ops[1].imm & 0xffffffffffffffff))
            else:
                self.setr(ops[0].reg, self.get(ops[1].reg))
        elif m == 'movk':
            v = self.get(ops[0].reg)
            if v and v[0] == 'imm':
                sh = ops[1].shift.value if ops[1].shift.type else 0
                self.setr(ops[0].reg, ('imm', (v[1] & ~(0xffff << sh)) | (ops[1].imm << sh)))
        elif m in ('ldr', 'ldur') and ops[1].type == ARM64_OP_MEM:
            self.load(ops[0], ops[1].mem)
        elif m == 'ldp' and ops[2].type == ARM64_OP_MEM:
            base, d = self.mem_base(ops[2].mem)
            w = 4 if self.i.reg_name(ops[0].reg)[0] in 'ws' else 8
            if base and base[0] == 'sp' and isinstance(base[1], int):
                for n, op in enumerate(ops[:2]):
                    self.load_sp(op, base[1] + d + n * w)
            else:
                self.setr(ops[0].reg, None)
                self.setr(ops[1].reg, None)
        elif m in ('str', 'stur') and ops[1].type == ARM64_OP_MEM:
            self.store(ops[0], ops[1].mem.base, ops[1].mem.disp)
        elif m == 'stp' and ops[2].type == ARM64_OP_MEM:
            w = 4 if self.i.reg_name(ops[0].reg)[0] in 'ws' else 8
            self.store(ops[0], ops[2].mem.base, ops[2].mem.disp)
            self.store(ops[1], ops[2].mem.base, ops[2].mem.disp + w)
        elif m == 'fmov' and len(ops) == 2:
            if ops[1].type == ARM64_OP_FP:
                self.setr(ops[0].reg, ('expr', num(ops[1].fp)))
            else:
                v = self.get(ops[1].reg)
                self.setr(ops[0].reg, ('expr', self.value_of(v)) if v else None)
        elif m in ('fadd', 'fsub', 'fmul', 'fdiv', 'fmax', 'fmin', 'fmaxnm', 'fminnm'):
            a = self.value_of(self.get(ops[1].reg))
            b = self.value_of(self.get(ops[2].reg))
            if m in ('fmax', 'fmin', 'fmaxnm', 'fminnm'):
                e = f'{m[:4]}({a}, {b})'
            else:
                e = f'({a} {dict(fadd="+", fsub="-", fmul="*", fdiv="/")[m]} {b})'
            self.setr(ops[0].reg, ('expr', e))
        elif m in ('fmadd', 'fmsub') and len(ops) == 4:
            a, b, c = (self.value_of(self.get(o.reg)) for o in ops[1:])
            self.setr(ops[0].reg, ('expr', f'({c} {"+" if m == "fmadd" else "-"} {a} * {b})'))
        elif m in ('fneg', 'fabs', 'fsqrt', 'frintm', 'frintp', 'frinta', 'frintn', 'frintz', 'frintx',
                   'scvtf', 'ucvtf', 'fcvtzs', 'fcvtzu', 'fcvtms', 'fcvtps', 'fcvtas', 'sxtw', 'uxtw'):
            a = self.value_of(self.get(ops[1].reg))
            self.setr(ops[0].reg, ('expr', f'{m}({a})' if m[0] != 's' and m[0] != 'u' else a))
        elif m == 'fcmp' or m == 'fccmp':
            a = self.value_of(self.get(ops[0].reg))
            b = num(ops[1].fp) if ops[1].type == ARM64_OP_FP else self.value_of(self.get(ops[1].reg))
            last_cmp = f'{a} ? {b}'
            self.emit(f'fcmp {cut(a)} ? {cut(b)}')
        elif m in ('cmp', 'cmn'):
            a = self.value_of(self.get(ops[0].reg))
            b = str(ops[1].imm) if ops[1].type == ARM64_OP_IMM else self.value_of(self.get(ops[1].reg))
            last_cmp = f'{a} ? {b}'
        elif m in ('fcsel', 'csel', 'csinc', 'cset', 'csetm'):
            if m in ('cset', 'csetm'):
                self.setr(ops[0].reg, ('expr', f'({last_cmp} {i.op_str.split(",")[-1].strip()})'))
            else:
                a = self.value_of(self.get(ops[1].reg))
                b = self.value_of(self.get(ops[2].reg))
                self.setr(ops[0].reg, ('expr', f'({last_cmp} {i.op_str.split(",")[-1].strip()} ? {a} : {b})'))
        elif m == 'tst':
            tst = True
        elif m.startswith('b.') or m in ('cbz', 'cbnz', 'tbz', 'tbnz'):
            if m in ('tbz', 'tbnz') and ops[1].imm == 0:
                v = self.value_of(self.get(ops[0].reg))
                if v not in ('?',):
                    self.emit(f'if {"!" if m == "tbz" else ""}({cut(v, 200)}) goto L{ops[2].imm:x}')
            elif m in ('tbz', 'tbnz') and ops[1].imm in (31, 63):
                v = self.value_of(self.get(ops[0].reg))
                if v.startswith('cmp('):
                    self.emit(f'if ({cut(v, 200)} {"<" if m == "tbnz" else ">="} 0) goto L{ops[2].imm:x}')
            elif not after_tst and m not in ('tbz', 'tbnz'):
                if m.startswith('b.'):
                    self.emit(f'if ({cut(last_cmp)}) {m[2:]} goto L{ops[0].imm:x}')
                else:
                    self.emit(f'if {m} {cut(self.value_of(self.get(ops[0].reg)))} goto L{ops[1].imm:x}')
        elif m == 'b':
            self.emit(f'goto L{ops[0].imm:x}')
        elif m == 'ret':
            self.emit('return')
        elif m == 'bl':
            self.call(ops[0].imm)
        elif m == 'blr':
            vid = self.R.get('x1')
            if vid and vid[0] == 'varid':
                o = self.R.get('x0')
                self.R['x0'] = ('ptr', f'{self.obj(o)}.{vid[1]}')
            else:
                self.R['x0'] = None
        else:
            if ops and ops[0].type == ARM64_OP_REG and m not in ('nop',):
                self.setr(ops[0].reg, None)
        return last_cmp, tst

    def load_sp(self, op, off):
        dst = self.i.reg_name(op.reg)
        if dst[0] in 'dqs':
            self.setr(op.reg, ('expr', self.S.get(off, f'[{off:#x}]')))
        elif off in self.P:
            self.setr(op.reg, self.P[off])
        else:
            self.setr(op.reg, ('val', off))

    def load(self, dst, mem):
        y = self.y
        base, d = self.mem_base(mem)
        if mem.index:
            self.setr(dst.reg, None)
            return
        if base is None:
            self.setr(dst.reg, None)
            return
        k = base[0]
        if k == 'sp' and isinstance(base[1], int):
            self.load_sp(dst, base[1] + d)
        elif k == 'args':
            self.setr(dst.reg, ('argp', d // 8))
        elif k == 'addr':
            va = base[1] + d
            r = y.rel.get(va)
            if self.i.reg_name(dst.reg)[0] == 'd':
                o = y.v2o(va)
                self.setr(dst.reg, ('imm', struct.unpack('<Q', y.data[o:o + 8])[0]) if o is not None else None)
            elif isinstance(r, str):
                if r.startswith('g_VAR_'):
                    self.setr(dst.reg, ('gvar', r[6:]))
                elif r.startswith('g_FUNC_'):
                    self.setr(dst.reg, ('gfunc', r[7:]))
                elif r == 'g_undefinedRV' and len(base) > 2 and base[2]:
                    self.setr(dst.reg, base[2])  # "argc > k ? args[k] : undefined": keep the argument
                elif r.startswith('gs_const'):
                    c = y.gs_const(r)
                    self.setr(dst.reg, ('const', repr(c[1]) if c[0] in ('str', 'num') else r))
                else:
                    self.setr(dst.reg, ('const', r))
            else:
                self.setr(dst.reg, None)
        elif k == 'gvar' and d == 8:
            self.setr(dst.reg, ('varid', base[1]))
        elif k == 'gfunc' and d == 8:
            self.setr(dst.reg, ('funcid', base[1]))
        else:
            self.setr(dst.reg, None)

    def store(self, src, basereg, d):
        base = self.get(basereg) if basereg else None
        if not (base and base[0] == 'sp' and isinstance(base[1], int)):
            return
        off = base[1] + d
        n = self.i.reg_name(src.reg)
        v = self.get(src.reg)
        if n[0] in 'dqs':
            if v and v[0] == 'imm':
                x = v[1]
                if x >> 32 == 5 and (x & 0xffffffff) == 0:
                    self.S[off - 8] = 'undefined'
                    return
                self.S[off] = num(struct.unpack('<d', struct.pack('<Q', x))[0])
            else:
                self.S[off] = self.value_of(v)
            return
        if n[0] == 'w':
            return  # flags/kind words
        self.P[off] = v
        if v is None:
            self.S.pop(off, None)
        elif v[0] == 'imm':
            x = v[1]
            if x >> 32 == 5 and (x & 0xffffffff) == 0:
                self.S[off - 8] = 'undefined'
            elif x == 0:
                self.S[off] = '0'
            else:
                self.S[off] = self.value_of(v)
        elif v[0] == 'val':
            if v[1] in self.S:
                self.S[off] = self.S[v[1]]
        elif v[0] == 'expr':
            self.S[off] = v[1]

    def arglist(self, p, n):
        if p is None or p[0] != 'sp' or not isinstance(p[1], int):
            return ['?'] * n
        return [self.deref(self.P.get(p[1] + 8 * k)) for k in range(n)]

    def ptr_slot(self, p):
        return p[1] if p and p[0] == 'sp' and isinstance(p[1], int) else None

    def call(self, addr):
        y, R = self.y, self.R
        S0 = dict(self.S)
        nm = y.callee(addr) or ''
        x = lambda n: R.get(f'x{n}')  # noqa: E731
        res = None
        if 'gml_Script_' in nm or 'gml_GlobalScript_' in nm:
            fn = re.search(r'gml_(?:Global)?Script_(\w+?)(?:P9C|$)', nm).group(1)
            argc = x(3)[1] if x(3) and x(3)[0] == 'imm' else 0
            args = self.arglist(x(4), argc)
            e = f'{fn}({", ".join(cut(a, 80) for a in args)})'
            self.emit(f'CALL {e}')
            res = self.ptr_slot(x(2))
            if res is not None:
                self.S[res] = e
            R['x0'] = x(2)
        elif 'CallLegacyFunction' in nm:
            fid = x(4)
            fn = fid[1] if fid and fid[0] == 'funcid' else '?'
            argc = x(3)[1] if x(3) and x(3)[0] == 'imm' else 0
            args = self.arglist(x(5), argc)
            e = f'{fn}({", ".join(cut(a, 80) for a in args)})'
            self.emit(f'CALL {e}')
            res = self.ptr_slot(x(2))
            if res is not None:
                self.S[res] = e
            R['x0'] = x(2)
        elif 'Variable_GetValue' in nm:
            vid = x(1)
            name = vid[1] if vid and vid[0] == 'varid' else '?'
            idx = x(2)
            ix = '' if idx and idx[0] == 'imm' and (idx[1] & 0xffffffff) == NOARR else f'[{self.value_of(idx)}]'
            e = f'{self.deref(x(0))}.{name}{ix}'
            res = self.ptr_slot(x(3))
            if res is not None:
                self.S[res] = e
        elif 'Variable_SetValue' in nm:
            vid = x(1)
            name = vid[1] if vid and vid[0] == 'varid' else '?'
            idx = x(2)
            ix = '' if idx and idx[0] == 'imm' and (idx[1] & 0xffffffff) == NOARR else f'[{self.value_of(idx)}]'
            self.emit(f'SET {cut(self.deref(x(0)), 60)}.{name}{ix} = {cut(self.deref(x(3)))}')
        elif nm == '_ZN8YYRValueaSERKS_' or nm == '_ZN8YYRValueaSEPKS_':
            v = self.deref(x(1))
            d = x(0)
            if d and d[0] == 'sp' and isinstance(d[1], int):
                self.S[d[1]] = v
                self.emit(f'[{d[1]:#x}] = {cut(v)}')
            elif d and d[0] == 'sp':
                self.emit(f'RESULT = {cut(v, 400)}')
            else:
                self.emit(f'SET {self.deref(d)} = {cut(v)}')
        elif nm.startswith('_ZN8YYRValue') and nm[12:15] in OPS:
            op = OPS[nm[12:15]]
            t = nm[15:]
            b = self.deref(x(1)) if t.startswith('RKS') else self.value_of(R.get('d0')) if t == 'd' \
                else self.value_of(x(1))
            d = x(0)
            a = self.deref(d)
            e = f'({a} {op} {b})'
            if d and d[0] == 'sp' and isinstance(d[1], int):
                self.S[d[1]] = e
                self.emit(f'[{d[1]:#x}] {op}= {cut(b)}')
            else:
                self.emit(f'SET {a} {op}= {cut(b)}')
        elif re.match(r'_Z(pl|mi|ml|dv|rm)RK8YYRValue', nm):
            op = BIN[nm[2:4]]
            t = nm[16:]
            a = self.deref(x(0))
            b = self.deref(x(1)) if t.startswith('RKS') or t.startswith('S') else \
                self.value_of(R.get('d0')) if t == 'd' else self.value_of(x(1))
            res = self.ptr_slot(x(8))
            if res is not None:
                self.S[res] = f'({a} {op} {b})'
            R['x0'] = x(8)
        elif 'YYCompareVal' in nm:
            R['x0'] = ('expr', f'cmp({cut(self.deref(x(0)), 70)}, {cut(self.deref(x(1)), 70)})')
        elif 'YYGML_max' in nm or 'YYGML_min' in nm:
            argc = x(1)[1] if x(1) and x(1)[0] == 'imm' else 0
            args = self.arglist(x(2), argc)
            e = f'{"max" if "max" in nm else "min"}({", ".join(cut(a, 70) for a in args)})'
            res = self.ptr_slot(x(0))
            if res is not None:
                self.S[res] = e
            self.emit(f'CALL {e}')
        elif 'YYGML_clamp' in nm:
            R['d0'] = ('expr', f'clamp({self.value_of(R.get("d0"))}, {self.value_of(R.get("d1"))}, '
                               f'{self.value_of(R.get("d2"))})')
        elif 'YYGML_random' in nm:
            R['d0'] = ('expr', f'random({self.value_of(R.get("d0"))})')
            self.emit(f'CALL {R["d0"][1]}')
        elif 'YYGML_irandom' in nm:
            R['x0'] = ('expr', f'irandom({self.value_of(x(0))})')
            self.emit(f'CALL {R["x0"][1]}')
        elif 'REAL_RValue' in nm:
            R['d0'] = ('expr', self.deref(x(0)))
        elif 'INT32_RValue' in nm or 'BOOL_RValue' in nm or 'INT64_RValue' in nm:
            R['x0'] = ('expr', ('bool ' if 'BOOL' in nm else '') + self.deref(x(0)))
        elif 'YYSetScriptRef' in nm:
            fn = x(1)
            d = self.ptr_slot(x(0))
            if d is not None:
                self.S[d] = f'func {fn[1] if fn else "?"}'
        elif 'CreateConstantArray' in nm:
            d = self.ptr_slot(x(0))
            if d is not None:
                self.S[d] = '[const array]'
        elif nm == '' and x(0) and x(1) and x(0)[0] == 'sp' and x(1)[0] in ('sp', 'argp', 'const', 'ptr'):
            if isinstance(x(0)[1], int):
                self.S[x(0)[1]] = self.deref(x(1))
        elif 'YYAlloc' in nm:
            R['x0'] = ('args',)
        elif any(s in nm for s in ('FREE_RValue', 'ContextStack', 'stack_chk', 'YYRValueD2', 'YYLocalArgs',
                                   'YYError', 'YYOpError', 'YYFree', 'cxa_guard')):
            pass
        else:
            self.emit(f'CALL {nm or hex(addr)}')
        for o, v in self.S.items():
            if S0.get(o, None) is not v:
                self.P.pop(o, None)
        for r in range(1, 19):
            if r != 8:
                R.pop(f'x{r}', None)
        for r in range(0, 8):
            if not ('YYGML_random' in nm or 'clamp' in nm or 'REAL_' in nm) or r:
                R.pop(f'd{r}', None) if r else None


def main():
    y = YYC(os.path.join(WORK, 'libyoyo.so'))
    y.build_consts(os.path.join(WORK, 'cache', 'consts.json'))
    os.makedirs(os.path.join(WORK, 'pseudo'), exist_ok=True)
    p = Pseudo(y)
    for f in sys.argv[1:]:
        lines = p.run(f)
        with open(os.path.join(WORK, 'pseudo', re.sub(r'[^A-Za-z0-9_]+', '', f) + '.txt'), 'w', encoding='utf-8') as fh:
            fh.write('\n'.join(lines))
        print(f, len(lines))


if __name__ == '__main__':
    main()
