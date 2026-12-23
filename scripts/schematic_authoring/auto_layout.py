"""Algorithmic schematic layout: netlist brief in, drawn layout out.

    auto_layout.py <board>.brief.json <out>.sch.json

A baseline with no model and no hand work. It writes the same layout file a
person would (`docs/spec/Schematic_Drawn_Layout.md`), so the same checker
proves its wiring and the same renderer draws it.

Method ("banded fan-out"):

* Every part with three or more pins is an *anchor*, drawn as a box.
  Supply pins go on top, ground pins on the bottom, signals left and right.
* Each signal pin owns a horizontal *lane* running away from the box. The
  two-pin parts on that pin's net are laid along the lane: a part to a rail
  hangs off it (up to a supply, down to ground), a part to another signal
  net sits in line and the lane continues on the far net.
* Box rows are spaced so that every lane has its own band. Lanes therefore
  never cross, whatever the circuit.
* A net that reaches another anchor ends in a named label instead of a
  wire. Parts between two rails (decoupling) form a bank under the anchor
  whose name they share, or on a last sheet.
* Power flow: a regulator, converter or protection IC takes its supply on
  the left and delivers on the right. A supply pin's lane carries that
  part's own input or output capacitors and ends in the rail's symbol; an
  inductor, ferrite or fuse from a switch node to a rail sits in line, so
  the path reads input, IC, inductor, output.
* Cells (an anchor with its lanes and banks) are packed onto sheets in
  rows, related instance names next to each other.
"""
import json
import re
import sys

from sch_author import Sheet, dumps

SHEET_W, SHEET_H = 230, 150      # packing limits, grid units
TAP = 10                         # spacing of parts hanging off a lane
POWER_STAGE = ('regulator', 'protection_ic', 'load_switch', 'converter')
SERIES_POWER = ('inductor', 'ferrite_bead', 'fuse')
INPUT_PIN = re.compile(r'^(V?IN\d*|VBUS|VCC\d*|VDD\d*|PVIN|AVIN|EN\d*|UVLO|OVP|OVLO|RT|SS|MODE|SYNC|ILIM|COMP)$', re.I)


def natural(s):
    return [int(t) if t.isdigit() else t for t in re.split(r'(\d+)', s)]


def even(n):
    return n + (n % 2)


class Cell:
    """One anchor with everything drawn around it, in coordinates local to
    the anchor's top-left corner."""

    def __init__(self, name):
        self.name = name
        self.parts, self.wires, self.flags = [], [], []
        self.box = None          # (title, x0, y0, x1, y1)
        self.x0 = self.y0 = self.x1 = self.y1 = 0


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
                self.two[name] = pins
        self.on_net = {}
        for name, pins in self.two.items():
            for p, n in pins:
                if n:
                    self.on_net.setdefault(n, []).append(name)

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
            if self.is_gnd(other):
                cell.flags.append(dict(at='%s.%s' % (c, po), net=other, len=1))
            else:
                cell.flags.append(dict(at='%s.%s' % (c, po), net=other, style='label', dir='down', len=1))
            cursor, down = x + TAP - 4, 12
        cursor += 4
        main.append(pt(cursor))
        cell.wires.append(main)
        cell.flags.append(dict(at=pt(cursor), net=net, len=3))
        return cursor + 4, 7, down

    def lane(self, cell, net, ref, s, anchor_pins, owner=None, own_nets=()):
        """Lay the two-pin parts of `net` along a lane leaving pin `ref`
        towards `s` (+1 right, -1 left). Returns (length, up, down)."""
        pt = lambda dx, dy=0: ref if dx == 0 and dy == 0 else '%s@%d,%d' % (ref, s * dx, dy)
        side = 'right' if s > 0 else 'left'
        cursor, up, down = 0, 1, 1
        main = [ref]
        drawn = len(anchor_pins)
        if owner and net in self.rail and not self.is_gnd(net):
            return self.rail_tail(cell, net, pt, main, 0, owner)
        if net in self.owned or net in self.rail:
            cell.flags.append(dict(at=ref, net=net, style='label', dir=side, len=3))
            return 3 + self.label_len(net), up, down
        self.owned.add(net)
        while True:
            cands = [c for c in self.on_net.get(net, []) if c not in self.placed and not self.is_bank(c)]
            hang, inline = [], []
            feed = None
            for c in cands:
                other = self.ends(c, net)[2]
                if owner and feed is None and other in self.rail and not self.is_gnd(other) and self.inst[c].get('class') in SERIES_POWER:
                    feed = c
                elif other and other not in self.rail:
                    inline.append(c)
                else:
                    hang.append(c)
            free = lambda c: self.ends(c, net)[2] not in self.owned and self.ends(c, net)[2] not in own_nets
            cont = feed or next((c for c in inline if free(c)), inline[0] if inline else None)
            spurs = [c for c in inline if c != cont]
            for c in hang + spurs:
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
                if other in self.rail:
                    cell.flags.append(dict(at='%s.%s' % (c, po), net=other, len=1))
                elif other:
                    cell.flags.append(dict(at='%s.%s' % (c, po), net=other, style='label', dir='down', len=1))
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
        if drawn < len(self.nets[net]['pins']):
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

    # ── an anchor (3+ pins) ──
    def anchor(self, name):
        i = self.inst[name]
        cell = Cell(name)
        self.placed.add(name)
        by_net = {}
        for p, v in sorted(i['pins'].items(), key=lambda kv: natural(kv[0])):
            if v.get('net'):
                by_net.setdefault(v['net'], []).append((p, v.get('dir', 'inout')))
        top, bottom, left, right, free = [], [], [], [], []
        for net, pins in by_net.items():
            names = [p for p, _ in pins]
            entry = (names[0] if len(names) == 1 else '%s=%s' % (self.shown(net) if net in self.rail else '/'.join(names), ','.join(names)), net, names)
            dirs = {d for _, d in pins}
            stage = any(k in i.get('class', '') for k in POWER_STAGE)
            if stage and not (net in self.rail and self.is_gnd(net)):
                # A power stage reads left to right: supply and control
                # in on the left, switch node and output on the right.
                (left if all(INPUT_PIN.match(n) for n in names) else right).append(entry)
            elif net in self.rail:
                (bottom if self.is_gnd(net) else top).append(entry)
            elif dirs == {'in'}:
                left.append(entry)
            elif dirs == {'out'}:
                right.append(entry)
            else:
                free.append(entry)
        if i.get('class') == 'connector':
            # A connector keeps its pins together, in order, on one side;
            # rails leave as named labels like any other net.
            free = sorted(top + bottom + left + right + free, key=lambda e: natural(e[2][0]))
            top, bottom, left, right = [], [], free, []
            free = []
        # Undirected pins keep their order: first half left, second half
        # right, less whatever the directed pins already put there.
        want_left = max(0, (len(left) + len(right) + len(free) + 1) // 2 - len(left))
        left += free[:want_left]
        right += free[want_left:]

        if any(k in i.get('class', '') for k in POWER_STAGE):
            # The supply pin heads the left side, an output rail the right.
            left.sort(key=lambda e: e[1] not in self.rail)
            right.sort(key=lambda e: e[1] not in self.rail)
        # Lanes are built busiest net first, so that a net is drawn on the
        # pin that sits on it and not reached through a neighbour's part.
        own_nets = {e[1] for e in left + right}
        built = {}
        busy = lambda e: -len([c for c in self.on_net.get(e[1], []) if not self.is_bank(c)])
        for s, entries in ((-1, left), (1, right)):
            for e in entries:
                built[e[0]] = None
        for e, s in sorted([(e, -1) for e in left] + [(e, 1) for e in right], key=lambda es: busy(es[0])):
            sub = Cell(name)
            built[e[0]] = (sub,) + tuple(self.lane(sub, e[1], '%s.%s' % (name, e[2][0]), s, e[2], name, own_nets - {e[1]}))

        def side_rows(entries, s):
            rows, y, prev_down, length = [], 0, 0, 0
            for label, net, names in entries:
                sub, ln, up, down = built[label]
                step = max(2, even(prev_down + up)) if rows else max(2, even(up + (2 if top else 0)))
                rows += [''] * (step // 2 - 1) + [label]
                prev_down = down
                length = max(length, ln)
                for k in ('parts', 'wires', 'flags'):
                    getattr(cell, k).extend(getattr(sub, k))
            rows += [''] * (even(prev_down) // 2 - 1 if rows else 0)
            return rows, length

        lrows, llen = side_rows(left, -1)
        rrows, rlen = side_rows(right, +1)
        spread = lambda es: [x for e in es for x in (e[0], '', '')][:-2] if es else []
        trow, brow = spread(top), spread(bottom)
        widest = lambda rows: max([len(r.split('=')[0]) * 0.58 for r in rows] + [0])
        w = max(even(int(widest(lrows) + widest(rrows) + 3.99)), 2 * max(len(trow), len(brow)) + 2, 6)
        h = max(2 * max(len(lrows), len(rrows)) + 2, 4)
        pins = {k: v for k, v in (('left', lrows), ('right', rrows), ('top', trow), ('bottom', brow)) if v}
        cell.parts.insert(0, dict(inst=name, at=[0, 0], symbol='box', w=w, pins=pins, label='above'))
        for label, net, names in top + bottom:
            cell.flags.append(dict(at='%s.%s' % (name, names[0]), net=net, len=2))
        cell.x0, cell.x1 = -(llen + 4), w + rlen + 4
        cell.y0, cell.y1 = -(10 if top else 6), h + (8 if bottom else 4)
        cell.title = '%s · %s' % (i['refdes'], i.get('hints', {}).get('part_no') or i['entity'])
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
                ln, u, d = self.lane(cell, net, ref, s, [p])
                ext[s], up, down = ln, max(up, u), max(down, d)
        cell.x0, cell.x1 = -(3 + ext[-1] + 3), 3 + ext[1] + 3
        cell.y0, cell.y1 = -up - 2, down + 2
        i = self.inst[name]
        cell.title = None
        return cell

    # ── rail-to-rail parts ──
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
        anchors = sorted((n for n, i in self.inst.items() if len(i['pins']) > 2),
                         key=lambda n: (-sum(1 for v in self.inst[n]['pins'].values() if v.get('net')), n))
        # Rail-to-rail parts belong to the anchor whose name they share.
        self.decaps, self.decap_owner = {}, {}
        for c in sorted((c for c in self.two if self.is_bank(c)), key=natural):
            best, score = None, 0
            for a in anchors:
                x, y = a.split('_'), c.split('_')
                k = 0
                while k < min(len(x), len(y)) and x[k] == y[k]:
                    k += 1
                if k >= max(1, len(x) - 1) and k > score:
                    best, score = a, k
            if best:
                self.decap_owner[c] = best
                (p1, n1), (p2, n2) = self.two[c]
                for n in (n1, n2):
                    if not self.is_gnd(n):
                        self.decaps.setdefault(best, {}).setdefault(n, []).append(c)
        cells = [self.anchor(a) for a in anchors]
        for name in sorted(self.two, key=natural):
            if name not in self.placed and not self.is_bank(name):
                cells.append(self.orphan(name))
        loose, by_cell = [], {}
        for c in sorted((c for c in self.two if c not in self.placed), key=natural):
            owner = self.decap_owner.get(c)
            (by_cell.setdefault(owner, []).append(c) if owner else loose.append(c))
        for cell in cells:
            if cell.name in by_cell:
                cell.y1 = self.bank(cell, by_cell[cell.name], cell.y1) + 2
        if loose:
            rest = Cell('rails')
            rest.title = 'RAIL DECOUPLING'
            # Keep each row of the bank within the sheet.
            y, row = 0, []
            for c in loose:
                row.append(c)
            per = (SHEET_W - 30) // 9
            groups = {}
            for c in loose:
                (p1, n1), (p2, n2) = self.two[c]
                groups.setdefault(n2 if self.is_gnd(n1) else n1, []).append(c)
            for net, caps in sorted(groups.items()):
                for k in range(0, len(caps), per):
                    y = self.bank(rest, caps[k:k + per], y)
            rest.y0, rest.y1 = 0, y + 4
            cells.append(rest)
        return self.pack(cells)

    def pack(self, cells):
        """Shelf packing: rows of cells, a new sheet when one is full."""
        order = {c.name: k for k, c in enumerate(cells)}
        cells = sorted(cells, key=lambda c: (c.name in self.two, self.inst.get(c.name, {}).get('class') == 'connector', order[c.name]))
        sheets, cur, x, y, row_h = [], [], 8, 12, 0
        def flush():
            nonlocal cur, x, y, row_h
            if cur:
                sheets.append(cur)
            cur, x, y, row_h = [], 8, 12, 0
        for c in cells:
            w, h = c.x1 - c.x0 + 6, c.y1 - c.y0 + 8
            if x > 8 and x + w > SHEET_W:
                x, y, row_h = 8, y + row_h + 4, 0
            if cur and y + h > SHEET_H:
                flush()
            cur.append((c, x - c.x0 + 3, y - c.y0 + 5, x, y, w, h))
            x, row_h = x + w + 4, max(row_h, h)
        flush()
        out = []
        for n, placed in enumerate(sheets):
            width = max(px + w for _, _, _, px, _, w, _ in placed) + 8
            height = max(py + h for _, _, _, _, py, _, h in placed) + 16
            big = next((c for c, *_ in placed if c.name in self.inst and c.name not in self.two), None)
            title = '%d · %s' % (n + 1, (big.title.split(' · ')[1] if big else 'Rails'))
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
            out.append(sh)
        return out


def main():
    brief = json.load(open(sys.argv[1]))
    lay = Layouter(brief)
    sheets = lay.run()
    text = dumps(sheets, lay.alias, {})
    open(sys.argv[2], 'w').write(text)


if __name__ == '__main__':
    main()
