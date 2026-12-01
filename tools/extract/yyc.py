"""Static analysis of GameMaker YYC builds (game code compiled to ARM64 in libyoyo.so).

YYC keeps every GML function as an exported symbol (gml_Script_<name>), and a struct
literal `{ a: 1, b: "x" }` becomes its own constructor function
(gml_Script____struct___<N>@<parent>@<script file>). This module reads those
constructors back into field -> value lists:

  * numbers are inline 64-bit immediates (or literal-pool doubles) stored into the field slot
  * strings are static RValues in .bss, filled by the C++ static initialisers at startup;
    `build_consts` maps their addresses to text by scanning .init_array
  * named constants (gs_const*) are initialised RValues in .data
  * values that are expressions in the parent function arrive as constructor arguments;
    `parent_args` reads what the parent passes, in order
"""
import json
import os
import re
import struct

from capstone import CS_ARCH_ARM64, CS_MODE_ARM, Cs
from capstone.arm64 import (ARM64_OP_FP, ARM64_OP_IMM, ARM64_OP_MEM, ARM64_OP_REG,
                            ARM64_REG_X0, ARM64_REG_X1)
from elftools.elf.elffile import ELFFile

DEBUG = bool(os.environ.get('YYC_DEBUG'))
SET = '_ZN8YYRValueaSERKS_'                                    # YYRValue::operator=(const YYRValue&)
DIRECT = '_Z24Variable_SetValue_DirectP12YYObjectBaseiiP6RValue'
CALLER_SAVED = [f'x{k}' for k in range(19)] + [f'd{k}' for k in list(range(8)) + list(range(16, 32))]


def _bits_to_double(v):
    return struct.unpack('<d', struct.pack('<Q', v & 0xffffffffffffffff))[0]


def decode_number(bits):
    """An RValue's 64-bit payload: GM asset references, else a double."""
    if (bits >> 56) == 0x01 and ((bits >> 32) & 0xffffff) < 0x100:
        return ('ref', (bits >> 32) & 0xffffff, bits & 0xffffffff)     # (kind, asset type, index)
    return ('num', _bits_to_double(bits))


class YYC:
    def __init__(self, so_path):
        self.path = so_path
        self.data = open(so_path, 'rb').read()
        self.elf = ELFFile(open(so_path, 'rb'))
        self.segs = [(s['p_vaddr'], s['p_offset'], s['p_filesz'])
                     for s in self.elf.iter_segments() if s['p_type'] == 'PT_LOAD']
        self.syms, self.byname = {}, {}
        for sec in self.elf.iter_sections():
            if sec.header.sh_type in ('SHT_SYMTAB', 'SHT_DYNSYM'):
                for s in sec.iter_symbols():
                    if s['st_value'] and s.name:
                        self.syms[s['st_value']] = s.name
                        self.byname[s.name] = (s['st_value'], s['st_size'])
        self.rel = {}
        for sec in self.elf.iter_sections():
            if sec.header.sh_type == 'SHT_RELA':
                st = self.elf.get_section(sec['sh_link'])
                for r in sec.iter_relocations():
                    self.rel[r['r_offset']] = (st.get_symbol(r['r_info_sym']).name
                                               if r['r_info_sym'] else r['r_addend'])
        self.md = Cs(CS_ARCH_ARM64, CS_MODE_ARM)
        self.md.detail = True
        self.plt = self._plt_names()
        self.consts = {}

    # --- basics ---------------------------------------------------------------------
    def v2o(self, v):
        for va, off, sz in self.segs:
            if va <= v < va + sz:
                return v - va + off

    def cstr(self, v):
        o = self.v2o(v)
        if o is None:
            return None
        e = self.data.find(b'\0', o, o + 4000)
        try:
            return self.data[o:e].decode('utf-8')
        except UnicodeDecodeError:
            return None

    def _plt_names(self):
        rela = self.elf.get_section_by_name('.rela.plt')
        st = self.elf.get_section(rela['sh_link'])
        got = {r['r_offset']: st.get_symbol(r['r_info_sym']).name for r in rela.iter_relocations()}
        plt = self.elf.get_section_by_name('.plt')
        o = self.v2o(plt['sh_addr'])
        ins = list(self.md.disasm(self.data[o:o + plt['sh_size']], plt['sh_addr']))
        out = {}
        for a, b in zip(ins, ins[1:]):
            if a.mnemonic == 'adrp' and b.mnemonic == 'ldr':
                g = a.operands[1].imm + b.operands[1].mem.disp
                if g in got:
                    out[a.address] = got[g]
        return out

    def callee(self, addr):
        return self.syms.get(addr) or self.plt.get(addr)

    def find(self, pattern):
        """Mangled function symbols matching a regex, in address order."""
        rx = re.compile(pattern)
        return sorted((n for n in self.byname if n.startswith('_Z') and rx.search(n)),
                      key=lambda n: self.byname[n][0])

    def disasm(self, name):
        a, sz = self.byname[name]
        o = self.v2o(a)
        return self.md.disasm(self.data[o:o + sz], a)

    def reg(self, r):
        n = self.md.reg_name(r)
        if n[0] == 'w' and n[1:].isdigit():
            return 'x' + n[1:]
        return {'wzr': 'xzr'}.get(n, n)

    def gs_const(self, name):
        va, _ = self.byname[name]
        if self.v2o(va) is None:
            # In .bss: strings are filled by a static initialiser (the consts map); anything
            # never written stays zeroed, and a zeroed RValue is the real number 0.0.
            return ('str', self.consts[va]) if va in self.consts else ('num', 0.0)
        raw = self.data[self.v2o(va):self.v2o(va) + 16]
        v, _flags, kind = struct.unpack('<QII', raw)
        if kind == 0:
            return ('num', _bits_to_double(v))
        if kind == 10:                                                  # int64
            return ('num', float(struct.unpack('<q', raw[:8])[0]))
        if kind == 13:
            return ('num', _bits_to_double(v))                          # bool
        if kind == 15:
            return decode_number(v)
        return ('unknown', f'{name}:kind{kind}')

    # --- string constants -----------------------------------------------------------
    def build_consts(self, cache_path):
        """Maps .bss addresses of static string RValues to their text (slow; cached per binary)."""
        key = f'{os.path.getsize(self.path)}:{os.path.getmtime(self.path)}'
        if os.path.exists(cache_path):
            cached = json.load(open(cache_path))
            if cached.get('key') == key:
                self.consts = {int(k, 16): v for k, v in cached['consts'].items()}
                return
        ia = self.elf.get_section_by_name('.init_array')
        fns = [self.rel.get(ia['sh_addr'] + i * 8) for i in range(ia['sh_size'] // 8)]
        bss = self.elf.get_section_by_name('.bss')
        b0, b1 = bss['sh_addr'], bss['sh_addr'] + bss['sh_size']
        res = {}
        for fa in fns:
            if not isinstance(fa, int):
                continue
            regs = {}
            o = self.v2o(fa)
            for i in self.md.disasm(self.data[o:o + 800000], fa):
                ops, m = i.operands, i.mnemonic
                if m == 'adrp':
                    regs[ops[0].reg] = ops[1].imm
                elif (m == 'add' and len(ops) == 3 and ops[1].type == ARM64_OP_REG
                      and ops[2].type == ARM64_OP_IMM and ops[1].reg in regs):
                    regs[ops[0].reg] = regs[ops[1].reg] + ops[2].imm
                elif m == 'mov' and len(ops) == 2 and ops[1].type == ARM64_OP_REG and ops[1].reg in regs:
                    regs[ops[0].reg] = regs[ops[1].reg]
                elif m == 'bl':
                    x0, x1 = regs.get(ARM64_REG_X0), regs.get(ARM64_REG_X1)
                    if x0 and b0 <= x0 < b1 and x1:
                        s = self.cstr(x1)
                        if s is not None:
                            res.setdefault(x0, s)
                    for r in list(regs):
                        if r in (ARM64_REG_X0, ARM64_REG_X1) or self.md.reg_name(r) in ('x2', 'x3'):
                            regs.pop(r)
                elif m == 'ret':
                    break
                elif (ops and ops[0].type == ARM64_OP_REG and m not in
                      ('str', 'stp', 'stur', 'cmp', 'tst', 'cbz', 'cbnz', 'tbz', 'tbnz')):
                    regs.pop(ops[0].reg, None)
        self.consts = res
        json.dump({'key': key, 'consts': {hex(k): v for k, v in res.items()}}, open(cache_path, 'w'))

    # --- struct constructors --------------------------------------------------------
    def struct_fields(self, name):
        """[(field, value)] in assignment order. value is ('num', x) | ('str', s) |
        ('ref', type, index) | ('arg', k) | ('unknown', addr)."""
        R = {'x4': ('args',)}                       # gml functions get (self, other, result, argc, args)
        temps, out, held_arg = {}, [], {}

        def val_of(v):
            if v is None:
                return None
            if v[0] == 'sp':
                return temps.get(v[1])
            if v[0] == 'addr' and v[1] in self.consts:
                return ('str', self.consts[v[1]])
            if v[0] == 'argptr':
                return ('arg', v[1])
            if v[0] == 'gsconst':
                return self.gs_const(v[1])

        for i in self.disasm(name):
            m, ops = i.mnemonic, i.operands
            dst = self.reg(ops[0].reg) if ops and ops[0].type == ARM64_OP_REG else None
            if m == 'adrp':
                if R.get(dst, (None,))[0] == 'argptr':
                    held_arg[dst] = R[dst]       # may be the `: undefined` branch of an argument read
                R[dst] = ('addr', ops[1].imm)
                continue
            if m == 'add' and len(ops) == 3 and ops[2].type == ARM64_OP_IMM:
                src = self.reg(ops[1].reg)
                if src == 'sp':
                    R[dst] = ('sp', ops[2].imm)
                elif R.get(src, (None,))[0] == 'addr':
                    R[dst] = ('addr', R[src][1] + ops[2].imm)
                else:
                    R.pop(dst, None)
                continue
            if m in ('mov', 'movz', 'movn') and len(ops) == 2 and ops[1].type == ARM64_OP_IMM:
                R[dst] = ('imm', ops[1].imm & 0xffffffffffffffff)
                continue
            if m in ('mov', 'fmov') and len(ops) == 2 and ops[1].type == ARM64_OP_REG:
                src = self.reg(ops[1].reg)
                if src == 'xzr':
                    R[dst] = ('imm', 0)
                elif src == 'sp':
                    R[dst] = ('sp', 0)
                elif src in R:
                    R[dst] = R[src]
                else:
                    R.pop(dst, None)
                continue
            if m == 'movk' and R.get(dst, (None,))[0] == 'imm':
                sh = ops[1].shift.value if ops[1].shift.type else 0
                R[dst] = ('imm', (R[dst][1] & ~(0xffff << sh)) | (ops[1].imm << sh))
                continue
            if m == 'fmov' and len(ops) == 2 and ops[1].type == ARM64_OP_FP:
                R[dst] = ('imm', struct.unpack('<Q', struct.pack('<d', ops[1].fp))[0])
                continue
            if m in ('ldr', 'ldur') and len(ops) == 2 and ops[1].type == ARM64_OP_MEM:
                bv = R.get(self.reg(ops[1].mem.base))
                disp = ops[1].mem.disp
                if bv and bv[0] == 'addr':
                    va = bv[1] + disp
                    r = self.rel.get(va)
                    if i.op_str.startswith('d'):
                        oo = self.v2o(va)
                        R[dst] = ('imm', struct.unpack('<Q', self.data[oo:oo + 8])[0])
                    elif r == 'g_undefinedRV' and dst in held_arg:
                        # `argc > k ? args[k] : undefined`, read linearly: keep the argument
                        R[dst] = held_arg.pop(dst)
                    elif isinstance(r, str) and r.startswith('g_VAR_'):
                        R[dst] = ('gvar', r[6:])
                    elif isinstance(r, str) and r.startswith('gs_const'):
                        R[dst] = ('gsconst', r)
                    else:
                        R.pop(dst, None)
                    continue
                if bv and bv[0] == 'gvar' and disp == 8:
                    R[dst] = ('varid', bv[1])
                    continue
                if bv and bv[0] == 'args':
                    R[dst] = ('argptr', disp // 8)
                    continue
                R.pop(dst, None)
                continue
            if m in ('str', 'stur') and len(ops) == 2 and ops[1].type == ARM64_OP_MEM:
                src = self.reg(ops[0].reg)
                bv = R.get(self.reg(ops[1].mem.base))
                disp = ops[1].mem.disp
                sv = ('imm', 0) if src == 'xzr' else R.get(src)
                wide = i.op_str[0] in 'xd'
                if self.reg(ops[1].mem.base) == 'sp' and wide:
                    if sv and sv[0] == 'imm':
                        temps[disp] = decode_number(sv[1])
                elif bv and bv[0] == 'sp' and wide:
                    if sv and sv[0] == 'imm' and disp == 0:
                        temps[bv[1]] = decode_number(sv[1])
                elif bv and bv[0] == 'slot' and disp == 0 and wide:
                    out.append((bv[1], decode_number(sv[1]) if sv and sv[0] == 'imm'
                                else ('unknown', hex(i.address))))
                continue
            if m == 'blr':                           # vtable call: get-or-create the field slot
                x1 = R.get('x1')
                for r in CALLER_SAVED:
                    R.pop(r, None)
                if x1 and x1[0] == 'varid':
                    R['x0'] = ('slot', x1[1])
                continue
            if m == 'bl':
                nm = self.callee(ops[0].imm)
                x0, x1, x3 = R.get('x0'), R.get('x1'), R.get('x3')
                if nm == SET:
                    v = val_of(x1)
                    if x0 and x0[0] == 'sp':
                        if v:
                            temps[x0[1]] = v
                    elif x0 and x0[0] == 'slot':
                        out.append((x0[1], v or ('unknown', hex(i.address))))
                elif nm == DIRECT and x1 and x1[0] == 'varid':
                    out.append((x1[1], val_of(x3) or ('unknown', hex(i.address))))
                for r in CALLER_SAVED:
                    R.pop(r, None)
                continue
            if dst and m not in ('cmp', 'tst', 'cbz', 'cbnz', 'tbz', 'tbnz', 'b', 'stp', 'str', 'stur'):
                R.pop(dst, None)
            if m == 'ldp':
                for op in ops[:2]:
                    R.pop(self.reg(op.reg), None)
        return out

    def parent_args(self, parent):
        """{struct number: [values]} for constants a parent function passes into its struct
        literals: the values seen after each constructor reference, in order."""
        name = self.find(rf'gml_Script_{parent}P9C')[0]
        R, cur, out = {}, None, {}
        for i in self.disasm(name):
            m, ops = i.mnemonic, i.operands
            dst = self.reg(ops[0].reg) if ops and ops[0].type == ARM64_OP_REG else None
            if m == 'adrp':
                R[dst] = ('addr', ops[1].imm)
            elif m in ('mov', 'movz') and len(ops) == 2 and ops[1].type == ARM64_OP_IMM:
                R[dst] = ('imm', ops[1].imm & 0xffffffffffffffff)
            elif m == 'movk' and R.get(dst, (None,))[0] == 'imm':
                sh = ops[1].shift.value if ops[1].shift.type else 0
                R[dst] = ('imm', (R[dst][1] & ~(0xffff << sh)) | (ops[1].imm << sh))
            elif m == 'add' and len(ops) == 3 and ops[2].type == ARM64_OP_IMM \
                    and R.get(self.reg(ops[1].reg), (None,))[0] == 'addr':
                va = R[self.reg(ops[1].reg)][1] + ops[2].imm
                R[dst] = ('addr', va)
                if cur and va in self.consts:          # a string constant passed in (e.g. array items)
                    out[cur].append(('str', self.consts[va]))
            elif m in ('str', 'stur') and len(ops) == 2 and dst and R.get(dst, (None,))[0] == 'imm':
                v = decode_number(R[dst][1])
                if v[0] == 'ref' and cur:
                    out[cur].append(v)
            elif m == 'bl' and (self.callee(ops[0].imm) or '').startswith('_Z25YYGML_CreateConstantArray'):
                count = R.get('x2', (None, None))[1]           # (result, self, count, values...)
                if cur and isinstance(count, int) and 0 < count <= len(out[cur]):
                    out[cur][-count:] = [('array', [v[1] for v in out[cur][-count:]])]
                for r in CALLER_SAVED:
                    R.pop(r, None)
            elif m == 'ldr' and len(ops) == 2 and ops[1].type == ARM64_OP_MEM:
                bv = R.get(self.reg(ops[1].mem.base))
                if bv and bv[0] == 'addr':
                    r = self.rel.get(bv[1] + ops[1].mem.disp)
                    if isinstance(r, str):
                        mm = re.search(r'gml_Script____struct___(\d+)_40_' + parent + r'_40_', r)
                        if mm:                                   # (nested literals never match: their
                                                                 #  name has the parent struct in between)
                            cur = int(mm.group(1))
                            out.setdefault(cur, [])
                        elif r.startswith('gs_const') and cur:
                            out[cur].append(self.gs_const(r))
                R.pop(dst, None)
            elif dst and m not in ('cmp', 'tst', 'cbz', 'cbnz', 'tbz', 'tbnz', 'b', 'stp', 'str', 'stur'):
                R.pop(dst, None)
        return out

    def eval_builder(self, parent):
        """Replays a parent function that builds nested data (arrays of structs holding arrays...)
        over a model of its stack. YYC evaluates such literals as an expression stack: each value
        lands in a stack slot, pointers to the slots are collected into argument lists, and the
        runtime builds the containers:
          YYGML_CallLegacyFunction(self, other, result, argc, NewGMLArray|NewGMLObject, args)
          YYGML_CreateConstantArray(result, self, count, ptr...)
          YYSetScriptRef(dst, constructor)     (the struct literal's constructor)
        Returns every object built, in order: [('obj', struct number, [arg values])].
        Values: ('num', x) | ('str', s) | ('ref', type, i) | ('array', [...]) | ('obj', n, args)
        | ('ctor', n) | ('unknown', why)."""
        R = {}
        M = {}                    # stack offset -> value or ('ptr', location)
        built = []

        def loc(v):
            return v if v and v[0] in ('sp', 'addr', 'gsconst', 'slotptr') else None

        def deref(v):
            if not v:
                return ('unknown', 'no location')
            if v[0] == 'sp':
                return M.get(v[1], ('unknown', f'empty slot sp+{v[1]:#x}'))
            if v[0] == 'addr':
                return ('str', self.consts[v[1]]) if v[1] in self.consts else ('unknown', f'global {v[1]:#x}')
            if v[0] == 'gsconst':
                return self.gs_const(v[1])
            if v[0] == 'slotptr':                 # an RValue reached through a pointer kept on the stack
                return M.get(('p', v[1]), ('unknown', f'nothing stored via {v[1]}'))
            return ('unknown', str(v))

        def ptr_at(off):
            p = M.get(off)
            return deref(p[1]) if p and p[0] == 'ptr' else ('unknown', f'no pointer at sp+{off:#x}')

        for i in self.disasm(self.find(rf'gml_Script_{parent}P9C')[0]):
            m, ops = i.mnemonic, i.operands
            dst = self.reg(ops[0].reg) if ops and ops[0].type == ARM64_OP_REG else None
            if m == 'adrp':
                R[dst] = ('addr', ops[1].imm)
                continue
            if m == 'add' and len(ops) == 3 and ops[2].type == ARM64_OP_IMM:
                imm = ops[2].imm << (ops[2].shift.value if ops[2].shift.type else 0)
                src = R.get(self.reg(ops[1].reg)) if self.reg(ops[1].reg) != 'sp' else ('sp', 0)
                R[dst] = (src[0], src[1] + imm) if src and src[0] in ('sp', 'addr') else None
                if R[dst] is None:
                    R.pop(dst)
                continue
            if m in ('mov', 'movz', 'movn') and len(ops) == 2 and ops[1].type == ARM64_OP_IMM:
                R[dst] = ('imm', ops[1].imm & 0xffffffffffffffff)
                continue
            if m == 'movk' and R.get(dst, (None,))[0] == 'imm':
                sh = ops[1].shift.value if ops[1].shift.type else 0
                R[dst] = ('imm', (R[dst][1] & ~(0xffff << sh)) | (ops[1].imm << sh))
                continue
            if m in ('mov', 'fmov') and len(ops) == 2 and ops[1].type == ARM64_OP_REG:
                src = self.reg(ops[1].reg)
                v = ('imm', 0) if src == 'xzr' else ('sp', 0) if src == 'sp' else R.get(src)
                if v is None and src.startswith('x'):
                    # a pointer set up somewhere we don't model (e.g. static storage in the
                    # prologue): name it, so writes and reads through it still pair up
                    v = R[src] = ('slotptr', ('reg', src, i.address))
                if v:
                    R[dst] = v
                else:
                    R.pop(dst, None)
                continue
            if m in ('ldr', 'ldur') and len(ops) == 2 and ops[1].type == ARM64_OP_MEM:
                base = self.reg(ops[1].mem.base)
                bv = R.get(base) if base != 'sp' else ('sp', 0)
                disp = ops[1].mem.disp
                R.pop(dst, None)
                if bv and bv[0] == 'addr':
                    r = self.rel.get(bv[1] + disp)
                    if isinstance(r, str):
                        mm = re.search(r'gml_Script____struct___(\d+)_40_', r)
                        if mm and r.count('struct___') == 1:
                            R[dst] = ('ctorfn', int(mm.group(1)))
                        elif r.startswith('g_FUNC_'):
                            R[dst] = ('gfunc', r[7:])
                        elif r.startswith('gs_const'):
                            R[dst] = ('gsconst', r)
                elif bv and bv[0] == 'gfunc' and disp == 8:
                    R[dst] = ('funcid', bv[1])
                elif bv and bv[0] == 'sp' and i.op_str[0] == 'x':
                    held = M.get(bv[1] + disp)
                    R[dst] = held[1] if held and held[0] == 'ptr' else ('slotptr', bv[1] + disp)
                continue
            if m in ('str', 'stur') and len(ops) == 2 and ops[1].type == ARM64_OP_MEM:
                base = self.reg(ops[1].mem.base)
                bv = ('sp', 0) if base == 'sp' else R.get(base)
                if bv and bv[0] == 'sp' and i.op_str[0] == 'x':
                    src = self.reg(ops[0].reg)
                    sv = ('imm', 0) if src == 'xzr' else R.get(src)
                    off = bv[1] + ops[1].mem.disp
                    if sv and loc(sv):
                        M[off] = ('ptr', sv)
                    elif sv and sv[0] == 'imm':
                        M[off] = decode_number(sv[1])
                    else:
                        M.pop(off, None)
                continue
            if m == 'bl':
                nm = self.callee(ops[0].imm) or ''
                x = {k: R.get(f'x{k}') for k in range(8)}
                if DEBUG and ('Legacy' in nm or 'Constant' in nm): print(hex(i.address), nm[:30], x, flush=True)
                ret = None
                if nm in (SET, '_ZN8YYRValueaSEPKS_') and x[0] and x[0][0] in ('sp', 'slotptr'):
                    M[x[0][1] if x[0][0] == 'sp' else ('p', x[0][1])] = deref(x[1])
                    ret = x[0]
                elif nm.startswith('_Z14YYSetScriptRef') and x[0] and x[0][0] == 'sp' and x[1] and x[1][0] == 'ctorfn':
                    M[x[0][1]] = ('ctor', x[1][1])
                elif nm.startswith('_Z25YYGML_CreateConstantArray') and x[0] and x[0][0] == 'sp':
                    n = x[2][1] if x[2] and x[2][0] == 'imm' else None
                    if n is None:
                        M[x[0][1]] = ('unknown', 'constant array of unknown size')
                    else:
                        vals = [deref(x[3 + k]) if k < 5 else ptr_at((k - 5) * 8) for k in range(n)]
                        M[x[0][1]] = ('array', vals)
                    ret = x[0]
                elif nm.startswith('_Z24YYGML_CallLegacyFunction') and x[2] and x[2][0] == 'sp':
                    argc = x[3][1] if x[3] and x[3][0] == 'imm' else 0
                    fn = x[4][1] if x[4] and x[4][0] == 'funcid' else '?'
                    args = [ptr_at(x[5][1] + 8 * k) for k in range(argc)] if x[5] and x[5][0] == 'sp' else []
                    if fn == 'NewGMLArray':
                        val = ('array', args)
                    elif fn == 'NewGMLObject' and args and args[0][0] == 'ctor':
                        val = ('obj', args[0][1], args[1:])
                        built.append(val)
                    else:
                        val = ('unknown', f'call {fn}')
                    M[x[2][1]] = val
                    ret = x[2]
                for r in CALLER_SAVED:
                    R.pop(r, None)
                if ret:
                    R['x0'] = ret
                continue
            if m == 'blr':
                for r in CALLER_SAVED:
                    R.pop(r, None)
                continue
            if dst and m not in ('cmp', 'tst', 'cbz', 'cbnz', 'tbz', 'tbnz', 'b', 'stp', 'str', 'stur'):
                R.pop(dst, None)
            if m == 'ldp':
                for op in ops[:2]:
                    R.pop(self.reg(op.reg), None)
        return built

    def structs_of(self, parent, script_file):
        """[(struct number, nested-in number or None, mangled name)] for a parent's struct literals."""
        res = []
        for n in self.find(rf'gml_Script____struct___\d+_40_(?:___struct___\d+_40_)?{parent}_40_{script_file}P9C'):
            nums = [int(x) for x in re.findall(r'struct___(\d+)', n)]
            res.append((nums[0], nums[1] if len(nums) > 1 else None, n))
        return sorted(res)
