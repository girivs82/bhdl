"""Algorithmic schematic layout: netlist brief in, drawn layout out.

    auto_layout.py <board>.brief.json <out>.sch.json

A baseline with no model and no hand work. It writes the same layout file a
person would (`docs/spec/Schematic_Drawn_Layout.md`), so the same checker
proves its wiring and the same renderer draws it.

Method ("banded fan-out"):

* Every part with three or more pins is an *anchor*. It is drawn with its
  library symbol when that is a shape (transistor, op-amp unit), else as a
  box: supply pins on top, ground pins on the bottom, signals left and right.
* Each signal pin owns a horizontal *lane* running away from the anchor.
  The two-pin parts on that pin's net are laid along the lane: a part to a
  rail hangs off it (up to a supply, down to ground), a part to another
  signal net sits in line and the lane continues on the far net.
* Rows are spaced so that every lane has its own band. Lanes therefore
  never cross, whatever the circuit.
* Power flow: a regulator, converter or protection IC takes its supply on
  the left and delivers on the right. A supply pin's lane carries that
  part's own input or output capacitors and ends in the rail's symbol; an
  inductor, ferrite or fuse from a switch node to a rail sits in line, so
  the path reads input, IC, inductor, output.
* Direct wiring: a connector or small part whose signals mostly go to one
  larger anchor is drawn at the end of that anchor's lanes, pin facing
  pin, and wired straight across. A transistor whose gate or base is
  driven by an anchor pin is drawn at the end of that pin's lane.
* A part between two pins of one anchor (a crystal, a boot capacitor)
  stands between those pins' lanes, which are made neighbours.
* Any other net that reaches another anchor ends in a named label. Parts
  between two rails (decoupling) hang on their owner's supply lane, or
  form a bank under the anchor whose name they share, or on a last sheet.
* Cells (an anchor with everything around it) are sorted into functional
  groups: the circuits that make or switch a supply rail, then one group
  per large IC with the cells that share most signal nets with it. Each
  group is packed in rows onto its own sheet or sheets. An overview sheet
  with every sheet as a block and the nets they share comes first.
"""
import json
import re
import sys

from sch_author import Sheet, dumps

SHEET_W, SHEET_H = 230, 150      # packing limits, grid units
TAP = 10                         # spacing of parts hanging off a lane
SMALL = 8                        # most pins a part may have to sit at another's lanes
POWER_STAGE = ('regulator', 'protection_ic', 'load_switch', 'converter')
SERIES_POWER = ('inductor', 'ferrite_bead', 'fuse')
INPUT_PIN = re.compile(r'^(V?IN\d*|VBUS|VCC\d*|VDD\d*|PVIN|AVIN|EN\d*|UVLO|OVP|OVLO|RT|SS|MODE|SYNC|ILIM|COMP)$', re.I)


def natural(s):
    return [int(t) if t.isdigit() else t for t in re.split(r'(\d+)', s)]


def even(n):
    return n + (n % 2)


def assemble(items, top_pad=0):
    """Rows for one side of a box. `items` is [(label, up, down)]: the
    space each pin's lane needs above and below. Returns the pin list with
    gaps and each pin's y below the box top."""
    rows, ys, y, prev_down = [], [], 0, 0
    for k, (label, up, down) in enumerate(items):
        y = max(2, even(up + top_pad)) if k == 0 else y + max(2, even(prev_down + up))
        rows += [''] * ((y - 2) // 2 - len(rows)) + [label]
        ys.append(y)
        prev_down = down
    if items:
        rows += [''] * max(0, even(prev_down) // 2 - 1)
    return rows, ys


class Cell:
    """One anchor with everything drawn around it, in coordinates local to
    the anchor's origin."""

    def __init__(self, name):
        self.name = name
        self.parts, self.wires, self.flags = [], [], []
        self.title = None
        self.unit_pins = None      # for one unit of a multi-unit part: its pins
        self.x0 = self.y0 = self.x1 = self.y1 = 0

    def merge(self, other, dx, dy):
        mv = lambda p: [p[0] + dx, p[1] + dy] if isinstance(p, list) else p
        for p in other.parts:
            self.parts.append(dict(p, at=mv(p['at'])))
        for w in other.wires:
            self.wires.append([mv(p) for p in w])
        for f in other.flags:
            self.flags.append(dict(f, at=mv(f['at'])))


class Layouter:
    def __init__(self, brief):
        self.inst = brief['instances']
        self.nets = brief['nets']
        self.rail = {n for n, v in self.nets.items() if v.get('class') in ('power', 'ground')}
        self.placed = set()
        self.owned = set()
        self.alias = {}
        taken = set(self.nets)
        for n in self.nets:
            if n.startswith('auto_'):
                short = n[5:]
                if short not in taken:
                    self.alias[n] = short
                    taken.add(short)
        # Two-pin parts by the nets they touch.
        self.two = {}
        for name, i in self.inst.items():
            pins = [(p, v.get('net')) for p, v in sorted(i['pins'].items(), key=lambda kv: natural(kv[0]))]
            if len(pins) == 2:
                # The symbol decides which pin is on the left.
                where = (i.get('shapes') or [{}])[0].get('pins', {})
                if all(p in where for p, _ in pins):
                    pins.sort(key=lambda pn: where[pn[0]][0])
                self.two[name] = pins
        self.on_net = {}
        for name, pins in self.two.items():
            for p, n in pins:
                if n:
                    self.on_net.setdefault(n, []).append(name)
        self.decaps, self.decap_owner, self.sats = {}, {}, {}

    # ── helpers ──
    def is_gnd(self, net):
        return self.nets.get(net, {}).get('class') == 'ground'

    def shown(self, net):
        return self.alias.get(net, net)

    def label_len(self, net):
        return int(len(self.shown(net)) * 0.75) + 3

    def is_bank(self, name):
        """Both ends on rails: decoupling, bleeders, rail-to-rail parts."""
        return all(n in self.rail for _, n in self.two[name])

    def ends(self, name, net):
        """(pin on `net`, other pin, other net, is `net` on the first pin)."""
        (p1, n1), (p2, n2) = self.two[name]
        return (p1, p2, n2, True) if n1 == net else (p2, p1, n1, False)

    def is_stage(self, name):
        return any(k in self.inst[name].get('class', '') for k in POWER_STAGE)

    def entries(self, name):
        """The connected pins of a part, one entry per net:
        (drawn label, net, pin names, pin directions)."""
        by_net = {}
        for p, v in sorted(self.inst[name]['pins'].items(), key=lambda kv: natural(kv[0])):
            if v.get('net'):
                by_net.setdefault(v['net'], []).append((p, v.get('dir', 'inout')))
        out = []
        for net, pins in by_net.items():
            names = [p for p, _ in pins]
            label = names[0] if len(names) == 1 else '%s=%s' % (self.shown(net) if net in self.rail else '/'.join(names), ','.join(names))
            out.append((label, net, names, {d for _, d in pins}))
        return out

    def end_flag(self, cell, ref, net, direction, length=2):
        """The symbol or label that ends a pin pointing up or down."""
        if net in self.rail and self.is_gnd(net) == (direction == 'down'):
            cell.flags.append(dict(at=ref, net=net, len=length))
        else:
            cell.flags.append(dict(at=ref, net=net, style='label', dir=direction, len=length))

    # ── one lane ──
    def rail_tail(self, cell, net, pt, main, cursor, owner):
        """Finish a lane that has arrived on supply rail `net`: hang the
        owner's own capacitors on that rail, then the rail's symbol."""
        down = 1
        for c in [c for c in self.decaps.get(owner, {}).get(net, []) if c not in self.placed]:
            self.placed.add(c)
            pn, po, other, first = self.ends(c, net)
            x = cursor + 4
            cell.parts.append(dict(inst=c, at=pt(x, 5), rot=90 if first else 270))
            main.append(pt(x))
            cell.wires.append([pt(x), '%s.%s' % (c, pn)])
            self.end_flag(cell, '%s.%s' % (c, po), other, 'down', 1)
            cursor, down = x + TAP - 4, 12
        cursor += 4
        main.append(pt(cursor))
        cell.wires.append(main)
        cell.flags.append(dict(at=pt(cursor), net=net, len=3))
        return cursor + 4, 7, down

    def lane(self, cell, net, ref, s, n_pins, owner=None, own_nets=(), joined=0, shift=0, tap=False):
        """Lay the two-pin parts of `net` along a lane leaving pin `ref`
        towards `s` (+1 right, -1 left). `joined` pins of another part will
        be wired to the lane's end by the caller, so the lane stays on its
        net and ends bare. `shift` moves the lane up or down from its pin.
        `tap` leaves a corner near the pin for a part the caller hangs
        between this lane and its neighbour.
        Returns (length, up, down)."""
        def pt(dx, dy=0):
            return ref if dx == 0 and dy + shift == 0 else '%s@%d,%d' % (ref, s * dx, dy + shift)
        side = 'right' if s > 0 else 'left'
        cursor, up, down = 0, 1, 1
        main = [ref]
        if shift:
            main += ['%s@%d,0' % (ref, s * 2), pt(2)]
            cursor = 2
        drawn = n_pins + joined
        if tap:
            main.append(pt(4))
            cursor, drawn = 10, drawn + 1
        if owner and net in self.rail and not self.is_gnd(net) and not joined:
            return self.rail_tail(cell, net, pt, main, cursor, owner)
        if (net in self.owned or net in self.rail) and not joined:
            if tap:
                main.append(pt(cursor))
            if len(main) > 1:
                cell.wires.append(main)
            cell.flags.append(dict(at=pt(cursor), net=net, style='label', dir=side, len=3))
            return cursor + 3 + self.label_len(net), up, down
        self.owned.add(net)
        while True:
            cands = [c for c in self.on_net.get(net, []) if c not in self.placed and not self.is_bank(c)]
            hang, inline, feed = [], [], None
            for c in cands:
                other = self.ends(c, net)[2]
                if owner and not joined and feed is None and other in self.rail and not self.is_gnd(other) and self.inst[c].get('class') in SERIES_POWER:
                    feed = c
                elif other and other not in self.rail:
                    inline.append(c)
                else:
                    hang.append(c)
            free = lambda c: self.ends(c, net)[2] not in self.owned and self.ends(c, net)[2] not in own_nets
            cont = None if joined else (feed or next((c for c in inline if free(c)), inline[0] if inline else None))
            for c in hang + [c for c in inline if c != cont]:
                pn, po, other, first = self.ends(c, net)
                self.placed.add(c)
                drawn += 1
                x = cursor + 4
                goes_up = other in self.rail and not self.is_gnd(other)
                if goes_up:
                    cell.parts.append(dict(inst=c, at=pt(x, -5), rot=270 if first else 90))
                    up = max(up, 12)
                else:
                    cell.parts.append(dict(inst=c, at=pt(x, 5), rot=90 if first else 270))
                    down = max(down, 12)
                main.append(pt(x))
                cell.wires.append([pt(x), '%s.%s' % (c, pn)])
                if other:
                    self.end_flag(cell, '%s.%s' % (c, po), other, 'up' if goes_up else 'down', 1)
                cursor = x + TAP - 4
            if cont is None:
                break
            pn, po, other, first = self.ends(cont, net)
            self.placed.add(cont)
            drawn += 1
            if drawn < len(self.nets[net]['pins']):
                # The net goes on elsewhere: name it before leaving it.
                x = cursor + 3
                main.append(pt(x))
                cell.flags.append(dict(at=pt(x), net=net, style='label', dir='up', len=1))
                up = max(up, 4)
                cursor = x + self.label_len(net) // 2
            cx = cursor + 7
            cell.parts.append(dict(inst=cont, at=pt(cx), rot=(0 if first else 180) if s > 0 else (180 if first else 0)))
            up = max(up, 4)
            main.append('%s.%s' % (cont, pn))
            cell.wires.append(main)
            main = ['%s.%s' % (cont, po)]
            cursor = cx + 3
            net, drawn = other, 1
            if cont == feed:
                ln, u, d = self.rail_tail(cell, net, pt, main, cursor, owner)
                return ln, max(up, u), max(down, d)
            if net in self.owned or net in own_nets:
                cursor += 3
                main.append(pt(cursor))
                cell.wires.append(main)
                cell.flags.append(dict(at=pt(cursor), net=net, style='label', dir=side))
                return cursor + self.label_len(net), up, down
            self.owned.add(net)
        more = drawn < len(self.nets[net]['pins'])
        if joined:
            if more:
                x = cursor + 3
                main.append(pt(x))
                cell.flags.append(dict(at=pt(x), net=net, style='label', dir='up', len=1))
                up = max(up, 4)
                cursor = x + self.label_len(net) // 2
            if cursor and main[-1] != pt(cursor):
                main.append(pt(cursor))
        elif more:
            if cursor == 0:
                cell.flags.append(dict(at=ref, net=net, style='label', dir=side, len=3))
                return 3 + self.label_len(net), up, down
            cursor += 3
            main.append(pt(cursor))
            cell.flags.append(dict(at=pt(cursor), net=net, style='label', dir=side))
            cursor += self.label_len(net)
            if len(main) > 1:
                cell.wires.append(main)
            return cursor, up, down
        if len(main) > 1:
            cell.wires.append(main)
        return cursor, up, down

    # ── a box: a host with its satellites, or a satellite on its host ──
    def build_box(self, name, join=None):
        """`join` (for a satellite) is [(net, y)]: the nets its host wires
        to, top to bottom, and each one's y below the first. Returns the
        cell, with `left_y0` (the first left pin's y) for a satellite."""
        i = self.inst[name]
        cell = Cell(name)
        self.placed.add(name)
        ents = self.entries(name)
        stage = self.is_stage(name)
        connector = i.get('class') == 'connector'
        top, bottom, left, right, free, fixed = [], [], [], [], [], []
        join_nets = [n for n, _ in join] if join else []
        sats = self.sats.get(name, [])
        given = {n for _, nets in sats for n in nets}
        for e in ents:
            label, net, names, dirs = e
            if net in join_nets:
                fixed.append(e)
            elif net in given:
                pass
            elif join:
                # Everything a satellite does not share faces away from its host.
                (bottom if net in self.rail and self.is_gnd(net) and not connector else
                 top if net in self.rail and not connector else right).append(e)
            elif connector:
                free.append(e)
            elif stage and not (net in self.rail and self.is_gnd(net)):
                (left if all(INPUT_PIN.match(n) for n in names) else right).append(e)
            elif net in self.rail:
                (bottom if self.is_gnd(net) else top).append(e)
            elif dirs == {'in'}:
                left.append(e)
            elif dirs == {'out'}:
                right.append(e)
            else:
                free.append(e)
        if connector and not join:
            left, free = free, []
        by_net = {e[1]: e for e in ents}
        groups = [(b, [by_net[n] for n in sorted(nets, key=lambda n: natural(by_net[n][2][0]))]) for b, nets in sats]
        n_joined = sum(len(g) for _, g in groups)
        # Undirected pins keep their order: first half left, second half right.
        want_left = max(0, (len(left) + len(right) + len(free) + n_joined + 1) // 2 - len(left))
        left += free[:want_left]
        right += free[want_left:]
        if stage:
            left.sort(key=lambda e: e[1] not in self.rail)
            right.sort(key=lambda e: e[1] not in self.rail)

        # A part between two pins of this box (a crystal, a boot capacitor)
        # stands between their lanes, which are made neighbours.
        bridges, used = [], set()
        for side in (left, right):
            at = {e[1]: e for e in side if e[1] not in self.rail}
            for c in sorted(self.two, key=natural):
                (p1, n1), (p2, n2) = self.two[c]
                if c in self.placed or n1 == n2 or n1 not in at or n2 not in at or {n1, n2} & used:
                    continue
                a, b = sorted((at[n1], at[n2]), key=side.index)
                side.remove(b)
                side.insert(side.index(a) + 1, b)
                used |= {n1, n2}
                self.placed.add(c)
                bridges.append((c, a, b, -1 if side is left else 1))

        # Lanes, busiest net first, so that a net is drawn on the pin that
        # sits on it and not reached through a neighbour's part.
        own_nets = {e[1] for e in ents if e[1] not in self.rail}
        todo = [(e, -1, 0) for e in left] + [(e, 1, 0) for e in right]
        for b, g in groups:
            for e in g:
                k = 1 if b in self.shaped else len([1 for v in self.inst[b]['pins'].values() if v.get('net') == e[1]])
                todo.append((e, 1, k))
        busy = lambda t: -len([c for c in self.on_net.get(t[0][1], []) if not self.is_bank(c)])
        built = {}
        for e, s, k in sorted(todo, key=busy):
            sub = Cell(name)
            ln, up, down = self.lane(sub, e[1], '%s.%s' % (name, e[2][0]), s, len(e[2]), name, own_nets - {e[1]}, joined=k, tap=e[1] in used)
            built[e[1]] = [sub, ln, up, down]
            cell.merge(sub, 0, 0)

        for c, a, b, sd in bridges:
            built[a[1]][3] = max(built[a[1]][3], 5)
            built[b[1]][2] = max(built[b[1]][2], 5)

        # Satellites: each needs its rows to be as tall as it is.
        sat_cells = {}
        for b, g in groups:
            first, last = built[g[0][1]], built[g[-1][1]]
            if b in self.shaped:
                first[2], first[3] = max(first[2], 12), max(first[3], 12)
                continue
            _, rel = assemble([(e[0], built[e[1]][2], built[e[1]][3]) for e in g])
            sc = self.build_box(b, join=[(e[1], y - rel[0]) for e, y in zip(g, rel)])
            sat_cells[b] = sc
            first[2] = max(first[2], sc.left_y0 - sc.y0)
            last[3] = max(last[3], sc.y1 - sc.left_y0 - (rel[-1] - rel[0]) + 2)

        pad = 2 if top else 0
        if join:
            lrows, lys = [], []
            rows_at = {n: y for n, y in join}
            for e in sorted(fixed, key=lambda e: rows_at[e[1]]):
                y = 2 + pad + rows_at[e[1]]
                lrows += [''] * ((y - 2) // 2 - len(lrows)) + [e[0]]
            cell.left_y0 = 2 + pad
            llen = 0
        else:
            lrows, lys = assemble([(e[0], built[e[1]][2], built[e[1]][3]) for e in left], pad)
            llen = max([built[e[1]][1] for e in left] + [0])
        rorder = [e for _, g in groups for e in g] + right
        rrows, rys = assemble([(e[0], built[e[1]][2], built[e[1]][3]) for e in rorder], pad)
        ry = {e[1]: y for e, y in zip(rorder, rys)}
        spread = lambda es: [x for e in es for x in (e[0], '', '')][:-2] if es else []
        trow, brow = spread(top), spread(bottom)
        widest = lambda rows: max([len(r.split('=')[0]) * 0.58 for r in rows] + [0])
        w = max(even(int(widest(lrows) + widest(rrows) + 3.99)), 2 * max(len(trow), len(brow)) + 2, 6)
        h = max(2 * max(len(lrows), len(rrows)) + 2, 4)
        pins = {k: v for k, v in (('left', lrows), ('right', rrows), ('top', trow), ('bottom', brow)) if v}
        cell.parts.insert(0, dict(inst=name, at=[0, 0], symbol='box', w=w, pins=pins, label='above'))
        for e in top:
            cell.flags.append(dict(at='%s.%s' % (name, e[2][0]), net=e[1], len=2))
        for e in bottom:
            cell.flags.append(dict(at='%s.%s' % (name, e[2][0]), net=e[1], len=2))
        rlen = max([built[e[1]][1] for e in right] + [0])
        ly = {e[1]: y for e, y in zip(left, lys)}
        for c, a, b, sd in bridges:
            ys = ly if sd < 0 else ry
            gap = ys[b[1]] - ys[a[1]]
            pa, pb, _, first = self.ends(c, a[1])
            ra, rb = '%s.%s' % (name, a[2][0]), '%s.%s' % (name, b[2][0])
            cell.parts.append(dict(inst=c, at='%s@%d,%d' % (ra, sd * 4, gap // 2), rot=90 if first else 270))
            cell.wires.append(['%s@%d,0' % (ra, sd * 4), '%s.%s' % (c, pa)])
            cell.wires.append(['%s@%d,0' % (rb, sd * 4), '%s.%s' % (c, pb)])
        y1 = h + (8 if bottom else 4)
        for b, g in groups:
            reach = max(built[e[1]][1] for e in g) + 4
            pin = lambda e: '%s.%s' % (name, e[2][0])
            end = lambda e: pin(e) if built[e[1]][1] == 0 else '%s@%d,0' % (pin(e), built[e[1]][1])
            if b in self.shaped:
                e = g[0]
                view = self.shaped[b][0]
                gate = next(p for p, v in self.inst[b]['pins'].items() if v.get('net') == e[1] and p in view['pins'])
                gx = view['pins'][gate][0]
                cell.parts.append(dict(inst=b, at='%s@%d,0' % (pin(e), reach - gx)))
                cell.wires.append([end(e), '%s.%s' % (b, gate)])
                self.placed.add(b)
                rlen = max(rlen, reach - gx + self.shape_ends(cell, b, view, skip={gate}) + 4)
            else:
                sc = sat_cells[b]
                ox, oy = w + 2 + reach + 2, ry[g[0][1]] - sc.left_y0
                cell.merge(sc, ox, oy)
                for e in g:
                    bp = next(p for p, v in sorted(self.inst[b]['pins'].items(), key=lambda kv: natural(kv[0])) if v.get('net') == e[1])
                    cell.wires.append([end(e), '%s.%s' % (b, bp)])
                rlen = max(rlen, reach + 2 + sc.x1)
                y1 = max(y1, oy + sc.y1)
        cell.x0, cell.x1 = -(llen + 4), w + rlen + 4
        cell.y0, cell.y1 = -(10 if top else 6), y1
        cell.title = '%s · %s' % (i['refdes'], i.get('hints', {}).get('part_no') or i['entity'])
        return cell

    # ── a part drawn with its library shape ──
    def shape_ends(self, cell, name, view, skip=()):
        """Finish the pins of a shape that point up or down; returns how far
        the shape reaches to the right of its origin."""
        xs = [p[0] for p in view['pins'].values()]
        ys = [p[1] for p in view['pins'].values()]
        for p, (x, y) in view['pins'].items():
            net = self.inst[name]['pins'][p].get('net')
            if p in skip or not net or x in (min(xs), max(xs)) and min(xs) != max(xs) and y not in (min(ys), max(ys)):
                continue
            if x == min(xs) and y not in (min(ys), max(ys)) or x == max(xs) and y not in (min(ys), max(ys)):
                continue
            self.end_flag(cell, '%s.%s' % (name, p), net, 'up' if y < (min(ys) + max(ys)) / 2 else 'down', 2)
        return max(xs) + 8

    def side_pins(self, view):
        xs = [p[0] for p in view['pins'].values()]
        ys = [p[1] for p in view['pins'].values()]
        mid = lambda y: y not in (min(ys), max(ys)) or len(set(ys)) == 1
        left = sorted((p for p, (x, y) in view['pins'].items() if x == min(xs) and mid(y)), key=lambda p: view['pins'][p][1])
        right = sorted((p for p, (x, y) in view['pins'].items() if x == max(xs) and mid(y) and min(xs) != max(xs)), key=lambda p: view['pins'][p][1])
        return left, right

    def shaped_cell(self, name, view):
        i = self.inst[name]
        cell = Cell(name)
        self.placed.add(name)
        unit = view.get('unit')
        cell.unit_pins = set(view['pins']) if unit else None
        cell.parts.append(dict(inst=name, at=[0, 0], **({'unit': unit} if unit else {})))
        left, right = self.side_pins(view)
        ext = {-1: 0, 1: 0}
        up = down = 8
        # Feedback: an input tied to the output, or parts from the output
        # back to an input, go around the symbol (over it for the upper
        # input, under it for the lower).
        extra, follower = {}, set()
        outs = [p for p in right if i['pins'][p].get('net')]
        if len(outs) == 1 and i['pins'][outs[0]]['net'] not in self.rail:
            onet = i['pins'][outs[0]]['net']
            ox, oy = view['pins'][outs[0]]
            for p in left:
                ln = i['pins'][p].get('net')
                px, py = view['pins'][p]
                sign = -1 if py < oy else 1
                loops = []
                if ln == onet:
                    follower.add(p)
                    loops.append(None)
                elif ln and ln not in self.rail:
                    loops += [c for c in self.on_net.get(ln, []) if c not in self.placed and not self.is_bank(c) and self.ends(c, ln)[2] == onet]
                for k, c in enumerate(loops):
                    yl = sign * (11 + 6 * k)
                    if c is None:
                        cell.wires.append([[px, py], [px, yl], [ox, yl], [ox, oy]])
                        extra[onet] = extra.get(onet, 0) + 1
                    else:
                        self.placed.add(c)
                        first = self.ends(c, ln)[3]
                        cx = (px + ox) // 2
                        cell.parts.append(dict(inst=c, at=[cx, yl], rot=0 if first else 180))
                        cell.wires.append([[px, py], [px, yl], [cx - 3, yl]])
                        cell.wires.append([[cx + 3, yl], [ox, yl], [ox, oy]])
                        extra[ln] = extra.get(ln, 0) + 1
                        extra[onet] = extra.get(onet, 0) + 1
                    if sign < 0:
                        up = max(up, -yl + 5)
                    else:
                        down = max(down, yl + 4)
        for s, pins in ((-1, left), (1, right)):
            pins = [p for p in pins if i['pins'][p].get('net') and p not in follower]
            crowd = any(c not in self.placed and not self.is_bank(c) for p in pins for c in self.on_net.get(i['pins'][p]['net'], []))
            for k, p in enumerate(pins):
                y = view['pins'][p][1]
                shift = 0
                if crowd and len(pins) > 1:
                    mean = sum(view['pins'][q][1] for q in pins) / len(pins)
                    shift = int(round((k - (len(pins) - 1) / 2) * 14 - (y - mean)))
                ln, u, d = self.lane(cell, i['pins'][p]['net'], '%s.%s' % (name, p), s, 1 + extra.get(i['pins'][p]['net'], 0), shift=shift)
                ext[s] = max(ext[s], ln)
                up, down = max(up, u - y - shift), max(down, d + y + shift)
        self.shape_ends(cell, name, view, skip=set(left + right))
        xs = [p[0] for p in view['pins'].values()]
        cell.x0, cell.x1 = min(xs) - ext[-1] - 4, max(xs) + ext[1] + 4
        cell.y0, cell.y1 = -up - 6, down + 4
        cell.title = '%s%s · %s' % (i['refdes'], unit or '', i.get('hints', {}).get('part_no') or i['entity'])
        return cell

    # ── a one-pin part: a test point, a probe ──
    def single(self, name):
        cell = Cell(name)
        self.placed.add(name)
        pins = list(self.inst[name]['pins'].items())
        cell.parts.append(dict(inst=name, at=[0, 0], symbol='box', w=6, pins=dict(left=[p for p, _ in pins]), label='above'))
        ext = 4
        for p, v in pins:
            if v.get('net'):
                cell.flags.append(dict(at='%s.%s' % (name, p), net=v['net'], style='label', dir='left', len=2))
                ext = max(ext, 4 + self.label_len(v['net']))
        cell.x0, cell.x1 = -ext - 2, 10
        cell.y0, cell.y1 = -4, 8
        return cell

    # ── a two-pin part nothing else claimed ──
    def orphan(self, name):
        cell = Cell(name)
        self.placed.add(name)
        (p1, n1), (p2, n2) = self.two[name]
        cell.parts.append(dict(inst=name, at=[0, 0]))
        ext = {-1: 0, 1: 0}
        up = down = 4
        for s, p, net in ((-1, p1, n1), (1, p2, n2)):
            if not net:
                continue
            ref = '%s.%s' % (name, p)
            if net in self.rail:
                cell.flags.append(dict(at=ref, net=net, len=2))
                ext[s], up, down = 3, max(up, 6), max(down, 6)
            else:
                ln, u, d = self.lane(cell, net, ref, s, 1)
                ext[s], up, down = ln, max(up, u), max(down, d)
        cell.x0, cell.x1 = -(3 + ext[-1] + 3), 3 + ext[1] + 3
        cell.y0, cell.y1 = -up - 2, down + 2
        return cell

    def bank(self, cell, names, y):
        """Hang `names` from supply rails drawn under the cell. Returns the new bottom."""
        by_rail = {}
        for c in names:
            (p1, n1), (p2, n2) = self.two[c]
            first_is_top = not self.is_gnd(n1)
            top_net = n1 if first_is_top else n2
            by_rail.setdefault(top_net, []).append((c, first_is_top))
        for net, caps in sorted(by_rail.items()):
            y += 8
            x = cell.x0 + 6
            pts = [[x, y]]
            cell.flags.append(dict(at=[x, y], net=net, len=3))
            for c, first in caps:
                x += 9
                self.placed.add(c)
                (p1, n1), (p2, n2) = self.two[c]
                tp, bp, bnet = (p1, p2, n2) if first else (p2, p1, n1)
                cell.parts.append(dict(inst=c, at=[x, y + 6], rot=90 if first else 270))
                pts.append([x, y])
                cell.wires.append([[x, y], '%s.%s' % (c, tp)])
                if self.is_gnd(bnet):
                    cell.flags.append(dict(at='%s.%s' % (c, bp), net=bnet, len=1))
                else:
                    cell.flags.append(dict(at='%s.%s' % (c, bp), net=bnet, style='label', dir='down', len=1))
            cell.wires.append(pts)
            cell.x1 = max(cell.x1, x + 8)
            y += 12
        return y

    # ── everything ──
    def run(self):
        size = lambda n: sum(1 for v in self.inst[n]['pins'].values() if v.get('net'))
        anchors = sorted((n for n, i in self.inst.items() if len(i['pins']) > 2), key=lambda n: (-size(n), n))
        self.shaped = {n: self.inst[n]['shapes'] for n in anchors if self.inst[n].get('shapes')}
        boxes = [a for a in anchors if a not in self.shaped]
        # Rail-to-rail parts belong to the anchor whose name they share.
        for c in sorted((c for c in self.two if self.is_bank(c)), key=natural):
            best, score = None, 0
            for a in boxes:
                x, y = a.split('_'), c.split('_')
                k = 0
                while k < min(len(x), len(y)) and x[k] == y[k]:
                    k += 1
                if k >= max(1, len(x) - 1) and k > score:
                    best, score = a, k
            if best:
                self.decap_owner[c] = best
                for _, n in self.two[c]:
                    if not self.is_gnd(n):
                        self.decaps.setdefault(best, {}).setdefault(n, []).append(c)
        # Satellites: a connector or small part that mostly talks to one
        # larger box sits at the end of that box's lanes.
        signals = lambda n: {v['net'] for v in self.inst[n]['pins'].values() if v.get('net') and v['net'] not in self.rail}
        host_of, hosts, taken = {}, set(), set()
        for b in sorted(anchors, key=lambda n: (size(n), n)):
            if b in hosts:
                continue
            if b in self.shaped:
                views = self.shaped[b]
                left, right = self.side_pins(views[0])
                if len(views) != 1 or len(left) != 1 or right:
                    continue
                mine = signals(b) & {self.inst[b]['pins'][left[0]].get('net')}
                need = 1
            else:
                if not (self.inst[b].get('class') == 'connector' or size(b) <= SMALL):
                    continue
                mine = signals(b)
                need = max(1, (len(mine) + 1) // 2)
            best, share = None, set()
            for h in boxes:
                if h == b or h in host_of or size(h) <= size(b):
                    continue
                s = {n for n in mine & signals(h) if (h, n) not in taken}
                if self.is_stage(h):
                    s = {n for n in s if not all(INPUT_PIN.match(p) for p, v in self.inst[h]['pins'].items() if v.get('net') == n)}
                if len(s) >= need and len(s) > len(share):
                    best, share = h, s
            if best:
                host_of[b] = best
                hosts.add(best)
                taken |= {(best, n) for n in share}
                self.sats.setdefault(best, []).append((b, sorted(share)))
        cells = []
        for a in anchors:
            if a in self.placed or a in host_of:
                continue
            if a in self.shaped:
                cells += [self.shaped_cell(a, v) for v in self.shaped[a]]
            else:
                cells.append(self.build_box(a))
        for name in sorted(self.two, key=natural):
            if name not in self.placed and not self.is_bank(name):
                cells.append(self.orphan(name))
        for name in sorted(self.inst, key=natural):
            if len(self.inst[name]['pins']) < 2 and name not in self.placed:
                cells.append(self.single(name))
        loose, by_cell = [], {}
        for c in sorted((c for c in self.two if c not in self.placed), key=natural):
            owner = self.decap_owner.get(c)
            owner = host_of.get(owner, owner)
            (by_cell.setdefault(owner, []).append(c) if owner else loose.append(c))
        for cell in cells:
            if cell.name in by_cell and cell.name not in self.shaped:
                cell.y1 = self.bank(cell, by_cell.pop(cell.name), cell.y1) + 2
        loose += [c for cs in by_cell.values() for c in cs]
        if loose:
            rest = Cell('rails')
            rest.title = 'RAIL DECOUPLING'
            per = (SHEET_W - 30) // 9
            groups, y = {}, 0
            for c in loose:
                (p1, n1), (p2, n2) = self.two[c]
                groups.setdefault(n2 if self.is_gnd(n1) else n1, []).append(c)
            for net, caps in sorted(groups.items()):
                for k in range(0, len(caps), per):
                    y = self.bank(rest, caps[k:k + per], y)
            rest.y0, rest.y1 = 0, y + 4
            cells.append(rest)
        return self.pack(cells)

    def groups(self, cells):
        """Sort cells into functional groups, one or more sheets each:
        everything that makes or switches a supply rail; then one group per
        large IC with the cells that share most signal nets with it."""
        order = {c.name: k for k, c in enumerate(cells)}
        nets = {}
        for c in cells:
            mine = set()
            for p in c.parts:
                only = c.unit_pins if p['inst'] == c.name else None
                mine |= {v['net'] for k, v in self.inst[p['inst']]['pins'].items() if v.get('net') and (only is None or k in only)}
            nets[id(c)] = mine
        signal = lambda c: nets[id(c)] - self.rail
        supply = lambda n: n in self.rail and not self.is_gnd(n)
        feeds = lambda c: any(supply(n) for n in nets[id(c)])
        # A regulator, or a part that joins two supply rails (a power switch).
        def joins(c):
            for p in c.parts:
                if p['inst'] in self.shaped:
                    only = c.unit_pins if p['inst'] == c.name else None
                    if len({v.get('net') for k, v in self.inst[p['inst']]['pins'].items() if supply(v.get('net')) and v.get('dir') != 'power' and (only is None or k in only)}) > 1:
                        return True
            return False
        stage = lambda c: joins(c) or any(self.is_stage(p['inst']) for p in c.parts)
        size = lambda c: sum(1 for v in self.inst[c.name]['pins'].values() if v.get('net'))
        hub = lambda c: (c.name in self.inst and c.name not in self.two and c.name not in self.shaped
                         and self.inst[c.name].get('class') != 'connector' and not stage(c))
        # The board's own hierarchy: a block with several parts inside it
        # is a group of its own, whatever its size.
        kids = {}
        for i in self.inst.values():
            if i.get('parent'):
                kids[i['parent']] = kids.get(i['parent'], 0) + 1
        block = lambda c: c.name in self.inst and kids.get(c.name, 0) >= 4 and not stage(c) and c.unit_pins is None
        hubs = [c for c in cells if block(c) or (hub(c) and size(c) >= SMALL)]
        if not hubs:
            hubs = sorted((c for c in cells if hub(c)), key=lambda c: -size(c))[:1]
        power = [c for c in cells if stage(c) or c.name == 'rails']
        groups = [['power', power]] + [[h.name, [h]] for h in hubs]
        rest = [c for c in cells if c not in power and c not in hubs]
        for g in groups[1:]:
            inside = [c for c in rest if self.inst.get(c.name, {}).get('parent') == g[0]]
            g[1] += inside
            rest = [c for c in rest if c not in inside]
        while rest:
            best = None
            for c in rest:
                for g in groups:
                    k = len(signal(c) & set().union(*[signal(m) for m in g[1]])) if g[1] else 0
                    if k and (best is None or k > best[0]):
                        best = (k, c, g)
            if best is None:
                # Nothing shares a signal with what is placed: a part that
                # sits on a supply rail belongs with the power circuits.
                c = next((c for c in rest if feeds(c) and (power or len(groups) == 1)), None)
                if c is None:
                    break
                best = (0, c, groups[0])
            best[2][1].append(best[1])
            rest.remove(best[1])
        if rest:
            groups.append(['other', rest])
        key = lambda c: (c.name == 'rails', c.name in self.two, self.inst.get(c.name, {}).get('class') == 'connector', order[c.name])
        # Power cells in the order the power flows: a cell that makes a
        # rail comes before the cells that take it in.
        made = {id(c): set(self.made_rails(c)) for c in groups[0][1]}
        def depth(c, seen=()):
            ins = {n for n in nets[id(c)] if supply(n)} - made[id(c)]
            return 1 + max([depth(o, seen + (id(c),)) for o in groups[0][1] if id(o) not in seen and o is not c and made[id(o)] & ins] + [0])
        rank = {id(c): depth(c) for c in groups[0][1]}
        # Other cells in the order the signal flows: a cell that drives a
        # net comes before the cells that take it in.
        drives = {}
        for c in cells:
            only = c.unit_pins
            drives[id(c)] = {v['net'] for k, v in self.inst.get(c.name, {}).get('pins', {}).items()
                             if v.get('dir') == 'out' and v.get('net') and (only is None or k in only)} - self.rail
        def stage_no(c, among, seen=()):
            ins = signal(c) - drives[id(c)]
            return 1 + max([stage_no(o, among, seen + (id(c),)) for o in among if id(o) not in seen and o is not c and drives[id(o)] & ins] + [0])
        out = []
        for name, members in groups:
            if not members:
                continue
            if name == 'power':
                k = lambda c: (c.name == 'rails', rank[id(c)], order[c.name])
            else:
                flow = {id(c): stage_no(c, members) if len(members) <= 12 else 0 for c in members}
                k = lambda c: key(c)[:3] + (flow[id(c)], order[c.name])
            out.append((name, sorted(members, key=k)))
        return out

    def made_rails(self, cell):
        """The supply rails a power cell delivers: those it touches other
        than on a regulator's input pins."""
        stages = [p['inst'] for p in cell.parts if self.is_stage(p['inst'])]
        taken = {v.get('net') for i in stages for pin, v in self.inst[i]['pins'].items() if INPUT_PIN.match(pin)}
        out = []
        for p in cell.parts if stages else []:
            for pin, v in sorted(self.inst[p['inst']]['pins'].items()):
                n = v.get('net')
                if n in self.rail and not self.is_gnd(n) and n not in taken and n not in out:
                    out.append(n)
        return out

    def group_title(self, name, placed, part):
        cells = [c for c, *_ in placed]
        again = ' (%d)' % part if part > 1 else ''
        if name == 'power':
            made = [self.shown(n) for c in cells for n in self.made_rails(c)]
            made = list(dict.fromkeys(made))
            if not made and all(c.name == 'rails' for c in cells):
                return 'Power · decoupling'
            if not made and not any(self.is_stage(p['inst']) for c in cells for p in c.parts):
                return 'Circuit' + again
            return 'Power' + (' · ' + ', '.join(made[:4]) if made else again)
        if name == 'other':
            return 'Other circuits' + again
        i = self.inst[name]
        label = i.get('hints', {}).get('part_no') or i['entity']
        if sum(1 for o in self.inst.values() if (o.get('hints', {}).get('part_no') or o['entity']) == label) > 1:
            label = '%s %s' % (i['refdes'], label)
        kinds = {self.inst[p['inst']].get('class') for c in cells for p in c.parts if p['inst'] != name and p['inst'] not in self.two}
        extra = [w for k, w in (('connector', 'connectors'), ('opamp', 'analog'), ('crystal', 'clock'), ('oscillator', 'clock')) if k in kinds]
        extra = list(dict.fromkeys(extra))
        if part > 1:
            return label + ' · ' + (extra[0] if extra else 'continued')
        return label + (' and ' + extra[0] if extra else '')

    def pack(self, cells):
        """Shelf packing, one functional group after another: rows of
        cells, a new sheet when one is full or a new group starts."""
        sheets, cur, x, y, row_h = [], [], 8, 12, 0
        group = col = None
        def flush():
            nonlocal cur, x, y, row_h, col
            if cur:
                sheets.append((group, cur))
            cur, x, y, row_h, col = [], 8, 12, 0, None
        for name, members in self.groups(cells):
            flush()
            group = name
            for c in members:
                w, h = c.x1 - c.x0 + 6, c.y1 - c.y0 + 8
                if col and col[1] + h <= y + row_h and w <= max(col[2], SHEET_W - col[0]):
                    # Room under the last cell of this row: stack it there.
                    cur.append((c, col[0] - c.x0 + 3, col[1] - c.y0 + 5, col[0], col[1], w, h))
                    x = max(x, col[0] + w + 4)
                    col = (col[0], col[1] + h + 4, max(col[2], w))
                    continue
                if x > 8 and x + w > SHEET_W:
                    x, y, row_h = 8, y + row_h + 4, 0
                if cur and y + h > SHEET_H:
                    flush()
                cur.append((c, x - c.x0 + 3, y - c.y0 + 5, x, y, w, h))
                col = (x, y + h + 4, w)
                x, row_h = x + w + 4, max(row_h, h)
        flush()
        out = []
        seen, names = {}, set()
        for n, (name, placed) in enumerate(sheets):
            seen[name] = seen.get(name, 0) + 1
            width = max(px + w for _, _, _, px, _, w, _ in placed) + 8
            height = max(py + h for _, _, _, _, py, _, h in placed) + 16
            title = self.group_title(name, placed, seen[name])
            while title in names:
                title += ' ·'
            names.add(title)
            sh = Sheet(title, [max(width, 60), max(height, 40)])
            for c, ox, oy, px, py, w, h in placed:
                mv = lambda p: [p[0] + ox, p[1] + oy] if isinstance(p, list) else p
                if getattr(c, 'title', None):
                    sh.box(c.title, px, py, px + w, py + h)
                for p in c.parts:
                    q = dict(p)
                    q['at'] = mv(q['at'])
                    sh.d['parts'].append(q)
                for wre in c.wires:
                    sh.d['wires'].append([mv(p) for p in wre])
                for f in c.flags:
                    g = dict(f)
                    g['at'] = mv(g['at'])
                    sh.d['flags'].append(g)
            sh.power = name == 'power'
            out.append(sh)
        return self.overview(out) + out

    def overview(self, sheets):
        """A first sheet with every other sheet as a block and the nets they
        share: power sheets on the left, the rest on the right, pins facing
        a channel in which each net has one vertical track."""
        if len(sheets) < 2:
            return []
        on = {}
        for sh in sheets:
            for p in sh.d['parts']:
                only = next((set(v['pins']) for v in self.shaped.get(p['inst'], []) if p.get('unit') and v.get('unit') == p['unit']), None)
                for k, v in self.inst[p['inst']]['pins'].items():
                    if v.get('net') and not self.is_gnd(v['net']) and (only is None or k in only):
                        on.setdefault(v['net'], set()).add(sh.d['name'])
        shared = sorted((n for n, where in on.items() if len(where) > 1), key=lambda n: (n not in self.rail, natural(self.shown(n))))
        if not shared:
            return []
        # A sheet of the nets between sheets is only worth drawing while
        # they can be followed: past that, it shows the supply rails.
        signals = [n for n in shared if n not in self.rail]
        hidden = len(signals) if len(signals) > 16 else 0
        if hidden:
            shared = [n for n in shared if n in self.rail]
        left = [sh for sh in sheets if sh.power] or sheets[:1]
        right = [sh for sh in sheets if sh not in left] or [left.pop()]
        track = {}
        width = lambda sh, nets: even(int(max([len(sh.d['name']) * 0.7] + [len(self.shown(n)) * 0.62 + 3 for n in nets]) + 2))
        ov = Sheet('Overview', [60, 40])
        pins_at = {}
        def column(col, side, y=12):
            w = max(width(sh, [n for n in shared if sh.d['name'] in on[n]]) for sh in col)
            placed = []
            for sh in col:
                nets = [n for n in shared if sh.d['name'] in on[n]]
                placed.append((sh, y, nets))
                for k, n in enumerate(nets):
                    pins_at.setdefault(n, []).append((sh.d['name'], y + 2 + 2 * k))
                y += 2 * len(nets) + 2 + 8
            return placed, w, y
        lcol, lw, lh = column(left, 'right')
        rcol, rw, rh = column(right, 'left', 13)
        x0 = 10
        # Tracks: nets that stay in the left column nearest to it (short
        # ones first), nets that stay in the right column nearest to that
        # (short ones last), nets that cross over in between.
        lnames = {sh.d['name'] for sh in left}
        def place(n):
            ys = [y for _, y in pins_at[n]]
            sides = {name in lnames for name, _ in pins_at[n]}
            span = max(ys) - min(ys)
            return (0, span) if sides == {True} else (2, -span) if sides == {False} else (1, min(ys))
        for k, n in enumerate(sorted(shared, key=place)):
            track[n] = x0 + lw + 2 + 4 + 2 * k
        rx = x0 + lw + 2 + 4 + 2 * len(shared) + 4
        for sh, y, nets in lcol:
            ov.block(sh.d['name'], x0, y, lw, right=nets)
        for sh, y, nets in rcol:
            ov.block(sh.d['name'], rx, y, rw, left=nets)
        for n in shared:
            ys = [y for _, y in pins_at[n]]
            if min(ys) != max(ys):
                ov.wire([track[n], min(ys)], [track[n], max(ys)])
            for name, y in pins_at[n]:
                ov.wire('%s.%s' % (name, n), [track[n], y])
        ov.d['size'] = [max(rx + rw + 14, 90 if hidden else 0), max(lh, rh) + 18]
        ov.note('Ground is on every sheet and is not drawn here.', x0, max(lh, rh) + 2)
        if hidden:
            ov.note('%d signal nets run between sheets; they are named on the sheets and not drawn here.' % hidden, x0, max(lh, rh) + 5)
        return [ov]

def main():
    brief = json.load(open(sys.argv[1]))
    lay = Layouter(brief)
    sheets = lay.run()
    text = dumps(sheets, lay.alias, {})
    open(sys.argv[2], 'w').write(text)


if __name__ == '__main__':
    main()
