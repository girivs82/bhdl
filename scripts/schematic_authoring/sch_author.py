"""Helper for writing drawn-schematic layouts (`<board>.bhdl.sch.json`).

A layout is authored, not generated: a person or a coding agent decides
where the parts go, the way a schematic is drawn by hand. This module only
removes the JSON typing. The format is `docs/spec/Schematic_Drawn_Layout.md`;
the workflow is `docs/guides/Drawing_Schematics.md`.

Coordinates are grid units (1 unit = 50 mil). A point is an `(x, y)` tuple
or one of the string forms the format accepts: `"R1.2"`, `"R1.2@dx,dy"`,
`"x=40"`, `"y=12"`, `"dx=5"`, `"dy=-3"`, `"^R1.2"`.
"""
import json
import sys


def _pt(p):
    return list(p) if isinstance(p, tuple) else p


class Sheet:
    """One sheet. `dx`/`dy` shift everything given as absolute coordinates
    when the layout is written, to move a finished sheet on its page."""

    def __init__(self, name, size, dy=0, dx=0):
        self.dy, self.dx = dy, dx
        self.d = dict(name=name, size=size, boxes=[], blocks=[], parts=[], uses=[], wires=[], flags=[], notes=[])

    def box(self, title, x0, y0, x1, y1):
        """A dashed, titled frame around a functional group."""
        self.d['boxes'].append(dict(title=title, rect=[x0, y0, x1, y1]))

    def block(self, sheet, x, y, w=None, **pins):
        """Another sheet drawn as a box (overview sheet); pins are net names per side."""
        b = dict(sheet=sheet, at=[x, y])
        if w:
            b['w'] = w
        b['pins'] = pins
        self.d['blocks'].append(b)

    def part(self, inst, x, y=None, rot=0, **kw):
        """Place a part. `x, y` is a grid point, or pass `x="U3.PIN@dx,dy"` and no `y`.
        Keywords: symbol, pins, w, map, unit, unused, label, flip."""
        p = dict(inst=inst, at=[x, y] if y is not None else x)
        if rot:
            p['rot'] = rot
        p.update(kw)
        self.d['parts'].append(p)

    def vpart(self, inst, x, y, **kw):
        """A two-pin part standing upright, pin 1 on top."""
        self.part(inst, x, y, 90, **kw)

    def wire(self, *pts):
        self.d['wires'].append([_pt(p) for p in pts])

    def flag(self, at, **kw):
        """Power flag by default; style="gnd" | "label" | "port", dir, len, net."""
        f = dict(at=_pt(at))
        f.update(kw)
        self.d['flags'].append(f)

    def gnd(self, at, len=1, **kw):
        """Ground symbol on a pin, or at a point of a ground wire."""
        self.flag(at, len=len, **({'net': 'GND'} if isinstance(at, tuple) else {}), **kw)

    def use(self, template, at, **args):
        """Stamp a template at `at`, binding its `$name` arguments."""
        self.d['uses'].append(dict(template=template, at=_pt(at), args=args))

    def note(self, text, x, y):
        self.d['notes'].append(dict(text=text, at=[x, y]))

    def _shifted(self):
        d, dx, dy = json.loads(json.dumps(self.d)), self.dx, self.dy
        if not (dx or dy):
            return d
        def sh(o):
            if isinstance(o, list) and len(o) == 2 and all(isinstance(v, int) for v in o):
                return [o[0] + dx, o[1] + dy]
            return o
        for b in d['boxes']:
            r = b['rect']
            b['rect'] = [r[0] + dx, r[1] + dy, r[2] + dx, r[3] + dy]
        for q in d['parts'] + d['uses'] + d['blocks']:
            q['at'] = sh(q['at'])
        d['wires'] = [[sh(t) for t in w] for w in d['wires']]
        for f in d['flags']:
            f['at'] = sh(f['at'])
        for n in d['notes']:
            n['at'] = [n['at'][0] + dx, n['at'][1] + dy]
        return d


def V(sheet, inst, x, y, **kw):
    """Shorthand for `sheet.vpart`."""
    sheet.vpart(inst, x, y, **kw)


def dumps(sheets, net_names=None, templates=None):
    """The layout as JSON text, one entry per line so diffs stay readable."""
    j = lambda v: json.dumps(v, ensure_ascii=False)
    out = ['{', '  "version": 1,', '  "net_names": {']
    out.append(',\n'.join('    %s: %s' % (j(k), j(v)) for k, v in (net_names or {}).items()))
    out += ['  },', '  "templates": {']
    out.append(',\n'.join('    %s: %s' % (j(k), j(v)) for k, v in (templates or {}).items()))
    out += ['  },', '  "sheets": [']
    blocks = []
    for s in sheets:
        d = s._shifted()
        lines = ['    {', '      "name": %s,' % j(d['name']), '      "size": %s,' % j(d['size'])]
        keys = [k for k in ('boxes', 'blocks', 'parts', 'uses', 'wires', 'flags', 'notes') if d.get(k)]
        for k in keys:
            lines.append('      "%s": [' % k)
            lines.append(',\n'.join('        ' + j(e) for e in d[k]))
            lines.append('      ]' + (',' if k != keys[-1] else ''))
        lines.append('    }')
        blocks.append('\n'.join(lines))
    out += [',\n'.join(blocks), '  ]', '}']
    return '\n'.join(out) + '\n'


def write(sheets, net_names=None, templates=None, path=None):
    """Write the layout to `path`, or to the path given on the command line."""
    path = path or (sys.argv[1] if len(sys.argv) > 1 else None)
    text = dumps(sheets, net_names, templates)
    if path:
        open(path, 'w').write(text)
    else:
        sys.stdout.write(text)
