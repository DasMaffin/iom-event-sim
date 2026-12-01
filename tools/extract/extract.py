"""Extracts the current event's data and icons from an Idle Obelisk Miner .xapk.

usage: python tools/extract/extract.py [path/to/game.xapk]

Writes web/data/event.json and web/img/icons/*.png. Fails instead of writing
if any value the page needs could not be resolved, so a game update that
changes the code shape shows up here and not as wrong numbers on the page.
"""
import datetime
import json
import os
import re
import shutil
import struct
import sys
import zipfile

from capstone.arm64 import ARM64_OP_FP, ARM64_OP_IMM, ARM64_OP_MEM

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from gm_data import GMData  # noqa: E402
from yyc import YYC  # noqa: E402

ROOT = os.path.abspath(os.path.join(os.path.dirname(__file__), '..', '..'))
WORK = os.path.join(ROOT, '_extract')
SCRIPT_FILE = 'sfEventNew'          # the new (2.2.x) event; the old one lives in funEvent*/controllerEvent
SPRITE = 1                          # GameMaker asset-reference type for sprites


def unpack(xapk):
    """Pulls the base APK's game.droid and the arm64 split's libyoyo.so out of the .xapk."""
    os.makedirs(WORK, exist_ok=True)
    droid = os.path.join(WORK, 'game.droid')
    lib = os.path.join(WORK, 'libyoyo.so')
    stamp = os.path.join(WORK, 'source.json')
    meta = {'xapk': os.path.basename(xapk), 'size': os.path.getsize(xapk)}
    if os.path.exists(stamp) and json.load(open(stamp)).get('xapk_meta') == meta:
        return json.load(open(stamp))['version']
    with zipfile.ZipFile(xapk) as z:
        manifest = json.loads(z.read('manifest.json')) if 'manifest.json' in z.namelist() else {}
        names = z.namelist()
        base = next(n for n in names if n.endswith('.apk') and not n.startswith('config.'))
        arm = next(n for n in names if 'arm64' in n and n.endswith('.apk'))
        for apk, inner, dest in ((base, 'assets/game.droid', droid), (arm, 'lib/arm64-v8a/libyoyo.so', lib)):
            with z.open(apk) as f, zipfile.ZipFile(f) as a, a.open(inner) as src, open(dest, 'wb') as out:
                shutil.copyfileobj(src, out)
    version = manifest.get('version_name') or re.sub(r'\D+', '.', os.path.basename(xapk)).strip('.')
    json.dump({'xapk_meta': meta, 'version': version}, open(stamp, 'w'))
    return version


class Extractor:
    def __init__(self):
        self.gm = GMData(os.path.join(WORK, 'game.droid'))
        self.yy = YYC(os.path.join(WORK, 'libyoyo.so'))
        os.makedirs(os.path.join(WORK, 'cache'), exist_ok=True)
        print('mapping string constants (first run takes a few minutes)...', flush=True)
        self.yy.build_consts(os.path.join(WORK, 'cache', 'consts.json'))
        self.icons = {}
        self.problems = []

    # --- reading struct literals ---------------------------------------------------
    def structs(self, parent):
        """Struct literals of a parent function as dicts; nested ones attach as 'corrupted'."""
        args = self.yy.parent_args(parent)
        top, nested = {}, {}
        for num, inside, name in self.yy.structs_of(parent, SCRIPT_FILE):
            fields = {}
            for key, val in self.yy.struct_fields(name):
                if key.startswith('___struct___'):
                    continue                                   # static method table, not data
                if val[0] == 'arg':
                    passed = args.get(num, [])
                    val = passed[val[1]] if val[1] < len(passed) else ('unknown', f'arg{val[1]}')
                fields[key] = val
            if inside:
                nested.setdefault(inside, []).append(fields)
            else:
                top[num] = fields
        for num, subs in nested.items():
            if len(subs) != 1 or 'corrupted' not in top[num]:
                self.problems.append(f'{parent} struct {num}: unexpected nested structs')
                continue
            top[num]['corrupted'] = ('struct', subs[0])
        return [top[k] for k in sorted(top)]

    def plain(self, fields, where):
        """Field dict -> JSON-ready values; records anything unresolved."""
        out = {}
        for k, v in fields.items():
            if v[0] == 'num':
                out[k] = int(v[1]) if float(v[1]).is_integer() else round(v[1], 10)
            elif v[0] == 'str':
                out[k] = v[1]
            elif v[0] == 'ref':
                out[k] = {'sprite': v[2]} if v[1] == SPRITE else {'asset': v[1], 'index': v[2]}
            elif v[0] == 'array':
                out[k] = [self.plain({'_': e}, f'{where}.{k}')['_'] if isinstance(e, tuple)
                          else e if isinstance(e, str) else int(e) if float(e).is_integer() else e for e in v[1]]
            elif v[0] == 'struct':
                out[k] = self.plain(v[1], f'{where}.{k}')
            else:
                out[k] = None
                self.problems.append(f'{where}.{k} unresolved ({v[1]})')
        return out

    def first_sprite_ref(self, func):
        """The first sprite reference a function loads as an immediate (its default sprite)."""
        regs = {}
        for i in self.yy.disasm(self.yy.find(rf'gml_Script_{func}P9C')[0]):
            ops = i.operands
            if i.mnemonic in ('mov', 'movz') and len(ops) == 2 and ops[1].type == ARM64_OP_IMM:
                regs[ops[0].reg] = ops[1].imm
            elif i.mnemonic == 'movk' and ops[0].reg in regs:
                sh = ops[1].shift.value if ops[1].shift.type else 0
                regs[ops[0].reg] = (regs[ops[0].reg] & ~(0xffff << sh)) | (ops[1].imm << sh)
                v = regs[ops[0].reg]
                if v >> 48 == 0x100 and (v >> 32) & 0xffff == SPRITE:
                    return v & 0xffffffff
        raise RuntimeError(f'no sprite reference in {func}')

    # --- icons ----------------------------------------------------------------------
    def icon(self, sprite, frame):
        key = f's{sprite}_{frame}'
        if key not in self.icons:
            self.icons[key] = (sprite, frame)
        return f'img/icons/{key}.png'

    def write_icons(self, out_dir):
        if os.path.isdir(out_dir):
            shutil.rmtree(out_dir)
        os.makedirs(out_dir)
        cache = os.path.join(WORK, 'cache')
        for key, (sprite, frame) in sorted(self.icons.items()):
            self.gm.sprite_frame(sprite, frame, cache).save(os.path.join(out_dir, f'{key}.png'))

    # --- the event ------------------------------------------------------------------
    def run(self, version):
        sprites = self.gm.sprites()
        upgrade_sheet = self.first_sprite_ref('event_get_icon_sprite')       # default upgrade icons
        currency_sheet = self.first_sprite_ref('event_currency_get_sprite')  # ores, bars, flakes

        resources = []
        for idx, r in enumerate(self.structs('resources_get_types')):
            p = self.plain(r, f'resource[{idx}]')
            p['index'] = idx
            if p.get('barSprite'):
                p['barIcon'] = self.icon(p['barSprite']['sprite'], p['barFrame'])
            if p.get('oreSprite'):
                p['oreIcon'] = self.icon(p['oreSprite']['sprite'], p['oreFrame'])
            resources.append(p)

        flakes = {}
        for f in self.structs('snowfall_get_flake_types'):
            p = self.plain(f, 'flake')
            p['icon'] = self.icon(currency_sheet, p['frame'])
            flakes[p['id']] = p

        def upgrade_icon(p):
            spr = p['iconSprite']['sprite'] if isinstance(p.get('iconSprite'), dict) else upgrade_sheet
            return self.icon(spr, p.get('iconFrame') or 0)

        # Upgrades shop: grouped by the resource bar they cost (barType = resource index)
        upgrades, order = {}, []
        for u in self.structs('upgrades_get_types'):
            p = self.plain(u, f"upgrades.{u.get('id', ('', '?'))[1]}")
            p['icon'] = upgrade_icon(p)
            if p['barType'] not in upgrades:
                order.append(p['barType'])
            upgrades.setdefault(p['barType'], []).append(p)
        upgrade_groups = [{
            'title': f"{resources[b]['barName']} Upgrades",   # as the game heads the section
            'icon': resources[b].get('barIcon'),
            'resource': b,
            'corruptedOnly': bool(resources[b].get('corruptedOnly')),
            'upgrades': upgrades[b],
        } for b in order]

        # Snowfall shop: grouped by category, in the game's layout order
        snow = [self.plain(u, f"snowfall.{u.get('id', ('', '?'))[1]}") for u in self.structs('snowfall_get_upgrade_types')]
        for p in snow:
            p['icon'] = upgrade_icon(p) if p.get('kind') == 'stat' else flakes[p['flakeType']]['icon']
        # only the category headers; the other layout structs are runtime rows (index, y)
        categories = [self.plain(s, 'snowfall_layout') for s in self.structs('snowfall_get_upgrade_layout')
                      if 'category' in s]
        snow_groups = [{
            'title': c['title'],
            'category': c['category'],
            'upgrades': [p for p in snow if p['category'] == c['category']],
        } for c in categories]

        missing = [p['id'] for p in snow if p['category'] not in {c['category'] for c in categories}]
        if missing:
            self.problems.append(f'snowfall upgrades outside any layout category: {missing}')
        describe = self.bonus_describer()
        for p in snow:                      # stat rows are described by event_describe_bonus in game
            if p.get('kind') == 'stat':
                p['description'] = describe(p['effect'], p['amountPerLevel'])
                if isinstance(p.get('corrupted'), dict) and 'amountPerLevel' in p['corrupted']:
                    p['corrupted']['description'] = describe(p['effect'], p['corrupted']['amountPerLevel'])

        training = self.training(upgrade_icon, describe)

        # Boons (shown in the game's Training tab): picked from boss offers, each up to maxPicks
        def bgr(c):                                     # GameMaker colours are 0xBBGGRR
            return f'#{c & 255:02x}{(c >> 8) & 255:02x}{(c >> 16) & 255:02x}'
        rarities = []
        for r in self.structs('boons_get_rarities'):
            p = self.plain(r, 'boon_rarity')
            p['color'], p['textColor'] = bgr(p['color']), bgr(p['textColor'])
            rarities.append(p)
        boons = []
        for p in self.built('boons_get_types'):
            p['icon'] = upgrade_icon(p)
            p['maxLevel'] = p['maxPicks']
            p['effectText'] = [describe(e['stat'], e['amount']) for e in p['effects']]
            boons.append(p)
        overflow = [self.plain(e, 'boon_overflow') for e in self.structs('boons_get_overflow_effects')]
        boon_info = {
            'rarities': rarities,
            'overflow': {'effects': overflow,
                         'effectText': [describe(e['stat'], e['amount']) for e in overflow]},
        }

        # Pets ("Event Buddies", shown in the game's Snowflakes tab)
        pet_sheet = self.first_sprite_ref('event_pets_get_sprite')
        pets = []
        for t in self.structs('event_pets_get_types'):
            p = self.plain(t, 'pet')
            p['icon'] = self.icon(pet_sheet, p['spriteFrame'])
            p['description'] = describe(p['effect'], p['amountPerLevel'])
            pets.append(p)
        pet_title = next((s['text'][1] for s in self.structs('event_pets_get_layout')
                          if s.get('kind') == ('str', 'title')), 'Event Buddies')
        snow_groups.append({'title': pet_title, 'category': 'pets', 'kind': 'pets', 'upgrades': pets})

        needed = ('id', 'name', 'maxLevel', 'icon')
        for p in [p for g in upgrade_groups + snow_groups for p in g['upgrades']] + training + boons:
            for k in needed:
                if p.get(k) in (None, ''):
                    self.problems.append(f"{p.get('id')}: missing {k}")

        return {
            'game': {'name': 'Idle Obelisk Miner', 'version': version},
            'extracted': datetime.date.today().isoformat(),
            'event': {'theme': 'Christmas' if 'christmas' in sprites[currency_sheet]['name'].lower() else None},
            'resources': resources,
            'flakes': list(flakes.values()),
            'shops': [
                {'id': 'upgrades', 'title': 'Refinery', 'groups': upgrade_groups},
                {'id': 'snowfall', 'title': 'Snowflakes', 'groups': snow_groups},
                {'id': 'training', 'title': 'Training', 'type': 'tree', 'nodes': training,
                 'boons': dict(boon_info, list=boons)},
            ],
            'combat': self.combat(),
        }

    # --- the fight ------------------------------------------------------------------
    # Numbers the fight uses that live in code rather than in struct literals. Each one is
    # looked for in the function named next to it; if an update changes it, the value is
    # gone from there and the extractor stops. What they mean is documented in sim/src/lib.rs.
    COMBAT_CONSTANTS = {
        'player': ('battlefield_set_player_stats', {
            'hpMax': 90, 'attack': 8, 'armor': 2, 'critChance': 10, 'critMult': 2,
            'lifestealAmount': 10, 'dodge': 5, 'attackDelay': 2, 'minAttackDelay': 0.4}),
        'minAttackDelay': ('battlefield_tick', 0.05),
        'moveSpeed': ('BattleUnit', 2.5),
        'tickSeconds': (r'^_Z\d+gml_Object_controllerAlexEventTest_Create_0', 1 / 60),
        'waveEndSeconds': (r'^_Z\d+gml_Object_controllerAlexEventTest_Create_0', 4.8),   # 1 / fadeSpeed
        'pathMinColumn': (r'^_Z\d+gml_Object_controllerAlexEventTest_Create_0', 2),
        'pathMaxColumn': (r'^_Z\d+gml_Object_controllerAlexEventTest_Create_0', 5),
        'pathColumns': ('anon_40_33513_40_gml_Object_controllerAlexEventTest_Create_0', 8),
        'pathRows': ('anon_40_33513_40_gml_Object_controllerAlexEventTest_Create_0', 11),
        'enemiesPerWave': ('anon_40_33513_40_gml_Object_controllerAlexEventTest_Create_0', 3),
        'enemyGap': ('anon_40_33513_40_gml_Object_controllerAlexEventTest_Create_0', 2),
        'bossWaveInterval': ('battlefield_get_boss_wave_interval', 5),
    }

    # Snowfall, which charges snowballs: (function, values) pairs merged into combat.snowfall.
    SNOWFALL_CONSTANTS = [
        ('___struct___396_40_snowfall_create_40_sfEventNew', {          # snowfall_create
            'firstSpawnSeconds': 3, 'spawnDelayMin': 12, 'spawnDelayMax': 20,
            'maxFlakes': 10, 'flakeRadius': 18}),
        ('_snowfall_spawn', {'fallSpeedMin': 45, 'fallSpeedMax': 95}),
        ('snowfall_update', {'minSpawnDelay': 0.05, 'blizzardOffset': 120}),
        ('___struct___279_40_battlefield_launch_snowball_40_sfEventNew', {'snowballSpeed': 8}),
    ]
    # Height of the snowfall area in pixels. The game uses the space between the top banner and
    # the screen bottom (minus 113), so it depends on the device; this is an assumption. It
    # only moves when a flake is caught by a few seconds, not how many are caught.
    SNOWFALL_AREA_HEIGHT = 1000

    def numbers_in(self, func):
        """Every number a function writes as an immediate, a 64-bit double or an fmov."""
        y = self.yy
        names = y.find(rf'gml_Script_{func}P9C') or y.find(rf'{func}P9C')
        if not names:
            self.problems.append(f'combat: no function {func}')
            return set()
        nums, regs, pages = set(), {}, {}
        for i in y.disasm(names[0]):
            ops = i.operands
            if i.mnemonic in ('mov', 'movz') and len(ops) == 2 and ops[1].type == ARM64_OP_IMM:
                v = ops[1].imm & 0xffffffffffffffff
                regs[ops[0].reg] = v
                if v < 1 << 32:
                    nums.add(float(v if v < 1 << 31 else v - (1 << 32)))
                else:
                    nums.add(struct.unpack('<d', struct.pack('<Q', v))[0])
            elif i.mnemonic == 'adrp':
                pages[ops[0].reg] = ops[1].imm
            elif i.mnemonic == 'ldr' and i.op_str.startswith(('d', 'x')) and len(ops) == 2                     and ops[1].type == ARM64_OP_MEM and ops[1].mem.base in pages:
                va = pages[ops[1].mem.base] + ops[1].mem.disp            # literal-pool double
                o = y.v2o(va)
                if isinstance(y.rel.get(va), str) and y.rel[va].startswith('gs_const'):
                    c = y.gs_const(y.rel[va])                            # shared constant RValue
                    if c[0] == 'num':
                        nums.add(c[1])
                elif o is not None and va not in y.rel:
                    nums.add(struct.unpack('<d', y.data[o:o + 8])[0])
            elif i.mnemonic == 'movk' and ops[0].reg in regs:
                sh = ops[1].shift.value if ops[1].shift.type else 0
                v = regs[ops[0].reg] = (regs[ops[0].reg] & ~(0xffff << sh)) | (ops[1].imm << sh)
                if sh == 48:
                    nums.add(struct.unpack('<d', struct.pack('<Q', v))[0])
            elif i.mnemonic == 'fmov' and len(ops) == 2 and ops[1].type == ARM64_OP_FP:
                nums.add(ops[1].fp)
        return nums

    def combat(self):
        one = lambda parent: [self.plain(s, parent) for s in self.structs(parent)]  # noqa: E731
        def unit(s):
            return {k: v for k, v in s.items() if k not in ('traits', 'description')}
        enemies = [unit(e) for e in one('battlefield_get_enemy_types')]
        boss = [unit(b) for b in one('battlefield_get_boss_type')]
        scaling = one('battlefield_get_wave_scaling')                 # [normal, corrupted]
        enrage = one('battlefield_get_enrage_settings')
        if len(boss) != 1 or len(scaling) != 2 or len(enrage) != 1 or not enemies:
            self.problems.append(f'combat: expected 1 boss, 2 wave scalings, 1 enrage setting '
                                 f'(got {len(boss)}, {len(scaling)}, {len(enrage)})')
            return None
        consts = {}
        for key, (func, want) in self.COMBAT_CONSTANTS.items():
            have = self.numbers_in(func)
            values = want if isinstance(want, dict) else {key: want}
            for k, v in values.items():
                if not any(abs(h - v) < 1e-12 for h in have):
                    self.problems.append(f'combat: {k}={v} not found in {func} any more')
            if isinstance(want, dict):
                consts[key] = want
            else:
                consts[key] = 1 / want if key == 'waveEndSeconds' else want
        snowfall = {'areaHeight': self.SNOWFALL_AREA_HEIGHT}
        for func, want in self.SNOWFALL_CONSTANTS:
            have = self.numbers_in(func)
            for k, v in want.items():
                if not any(abs(h - v) < 1e-12 for h in have):
                    self.problems.append(f'combat: snowfall {k}={v} not found in {func} any more')
            snowfall.update(want)
        # the abilities' numbers come from the Snowflakes upgrades (snowfall_get_upgrade_types)
        ups = {u.get('id'): u for u in (self.plain(s, 'snowfall') for s in self.structs('snowfall_get_upgrade_types'))}
        try:
            snowfall.update(
                catchPointMin=ups['auto_catch']['catchPointMin'], catchPointMax=ups['auto_catch']['catchPointMax'],
                flakesPerSnowball=ups['snowball']['snowflakesPerSnowball'],
                snowballDamageMult=ups['snowball']['damageMult'],
                blizzardChance=ups['blizzard']['chance'], blizzardFlakes=ups['blizzard']['flakeCount'])
        except KeyError as e:
            self.problems.append(f'combat: snowfall upgrade value missing: {e}')
        return dict(consts, enemies=enemies, boss=boss[0], snowfall=snowfall,
                    waveScaling={'normal': scaling[0], 'corrupted': scaling[1]}, enrage=enrage[0])

    # --- bonus text -----------------------------------------------------------------
    # Pairs each stat key with its label in event_describe_bonus. The function holds the 35
    # labels and the stat keys as constants; this table only says which goes with which, and
    # both sides are checked against the binary so a changed game fails loudly.
    BONUS_LABELS = {
        'hpMax': ' Max Health', 'hpMaxMult': ' Max Health',
        'attack': ' Attack Damage', 'attackMult': ' Attack Damage',
        'tapDamage': ' Resource Tap Damage', 'tapDamageMult': ' Resource Tap Damage',
        'goldMult': ' Coin Income', 'goldMultSeparate': ' Coin Income', 'goldMultRansom': ' Coin Income',
        'goldGain': '% Coin Income', 'lifestealAmount': '% Lifesteal Amount', 'hpRegen': '/s Health Regen',
        'critMult': 'x Crit Damage', 'dodge': '% Dodge', 'attackDelay': 's Attack Time',
        'refineryCapacity': ' Refinery Queue', 'spawnRate': '% Resource Spawn Rate',
        'lifesteal': '% Lifesteal Chance', 'enemyAttackDelay': 's Enemy Atk Time',
        'goldenMult': 'x Golden Resource Multi', 'goldenMultPercent': '% Golden Resource Multi',
        'accuracy': '% Accuracy', 'autoChance': '% Resource Auto Mine', 'critChance': '% Crit Chance',
        'armor': ' Armor', 'enemyCritMult': 'x Enemy Crit Dmg', 'maxResources': ' Max Resources On Field',
        'goldenChance': '% Golden Resource Chance', 'spawnDelay': 's Resource Spawn',
        'enemyAttack': ' Enemy Attack Damage', 'enemyArmor': ' Enemy Armor', 'refineSpeed': '% Refine Speed',
    }

    def function_strings(self, func):
        yy, regs, out = self.yy, {}, []
        for i in yy.disasm(yy.find(rf'gml_Script_{func}P9C')[0]):
            ops = i.operands
            if i.mnemonic == 'adrp':
                regs[ops[0].reg] = ops[1].imm
            elif i.mnemonic == 'add' and len(ops) == 3 and ops[2].type == ARM64_OP_IMM and ops[1].reg in regs:
                v = regs[ops[1].reg] + ops[2].imm
                if v in yy.consts:
                    out.append(yy.consts[v])
        return out

    def bonus_describer(self):
        strings = self.function_strings('event_describe_bonus')
        mults = set(self.function_strings('event_is_mult_bonus'))
        from collections import Counter
        have, want = Counter(strings), Counter(self.BONUS_LABELS.values())
        for label, n in want.items():
            if have[label] < n:
                self.problems.append(f'event_describe_bonus: label {label!r} missing or changed')
        keys = set(strings) - set(want)
        for key in self.BONUS_LABELS:
            if key not in keys:
                self.problems.append(f'event_describe_bonus: stat {key!r} no longer handled')
        new = {k for k in keys if re.fullmatch(r'[a-z][A-Za-z]+', k)} - set(self.BONUS_LABELS)
        if new:
            self.problems.append(f'event_describe_bonus handles stats without a label here: {sorted(new)}')

        def num(x):
            return f'{x:.4f}'.rstrip('0').rstrip('.')

        def describe(stat, amount):
            if stat not in self.BONUS_LABELS:
                self.problems.append(f'no bonus label for stat {stat!r}')
                return ''
            label = self.BONUS_LABELS[stat]
            if stat in mults:                     # percent multipliers read "x1.05 Max Health"
                return f'x{num(1 + amount / 100)}{label}'
            return f"{'-' if amount < 0 else '+'}{num(abs(amount))}{label}"
        return describe

    # --- nested data built by a parent function ------------------------------------
    def built(self, parent):
        """Top-level records (those with an `id`) a parent builds at runtime, as field dicts
        with arguments, nested effect lists and corrupted overrides filled in."""
        yy = self.yy
        S = {n: (inside, name) for n, inside, name in yy.structs_of(parent, SCRIPT_FILE)}
        nested = {inside: n for n, (inside, _) in S.items() if inside}

        def value(v):
            if v[0] == 'array':
                return ('array', [value(e) for e in v[1]])
            if v[0] == 'obj':
                return ('struct', obj(v[1], v[2]))
            return v

        def obj(n, args):
            fields = {}
            for k, v in yy.struct_fields(S[n][1]):
                if k.startswith('___struct___'):
                    continue
                if v[0] == 'arg':
                    v = args[v[1]] if v[1] < len(args) else ('unknown', f'arg{v[1]}')
                fields[k] = value(v)
            if n in nested:
                fields['corrupted'] = ('struct', obj(nested[n], []))
            return fields

        out = []
        for o in yy.eval_builder(parent):
            if 'id' in dict(yy.struct_fields(S[o[1]][1])):   # effect structs belong to their record
                out.append(self.plain(obj(o[1], o[2]), f'{parent}.{o[1]}'))
        return out

    # --- training (skill tree) -----------------------------------------------------
    def training(self, upgrade_icon, describe):
        nodes = []
        for p in self.built('training_get_stats'):
            p['icon'] = upgrade_icon(p)
            p['effectText'] = [describe(e['stat'], e['amount']) for e in p.get('effects', [])]
            nodes.append(p)
        ids = {n['id'] for n in nodes}
        for n in nodes:
            for parent in n.get('parents', []):
                if parent not in ids:
                    self.problems.append(f"training.{n['id']}: unknown parent {parent!r}")
        return nodes


def main():
    xapk = sys.argv[1] if len(sys.argv) > 1 else max(
        (os.path.join(ROOT, f) for f in os.listdir(ROOT) if f.endswith('.xapk')), key=os.path.getmtime)
    version = unpack(xapk)
    ex = Extractor()
    data = ex.run(version)
    if ex.problems:
        print('NOT WRITTEN, unresolved values:', *ex.problems, sep='\n  ')
        sys.exit(1)
    os.makedirs(os.path.join(ROOT, 'web', 'data'), exist_ok=True)
    with open(os.path.join(ROOT, 'web', 'data', 'event.json'), 'w', encoding='utf-8') as f:
        json.dump(data, f, indent=1, ensure_ascii=False)
    ex.write_icons(os.path.join(ROOT, 'web', 'img', 'icons'))
    n = sum(len(g['upgrades']) for s in data['shops'] for g in s.get('groups', [])) + \
        sum(len(s.get('nodes', [])) for s in data['shops'])
    print(f"wrote web/data/event.json: {n} upgrades, {len(ex.icons)} icons (game {version})")


if __name__ == '__main__':
    main()
