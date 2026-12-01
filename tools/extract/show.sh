#!/bin/sh
# Condensed view of an annotated function: only lines that carry meaning.
grep -E "CALL|= |g_VAR|'|gs_const|cmp|fcmp|fadd|fsub|fmul|fdiv|fmax|fmin|fcsel|fneg|fabs|scvtf|fcvt|frint|b\.[a-z]+ |cbz|cbnz|tbz|tbnz|ret$" "$1" \
 | grep -vE 'g_undefinedRV|SYYStackTrace|lsl +w|tst +w[0-9]+, w|#0x46$|CALL YYGML_SetO|ADDEND' | cut -c1-118
