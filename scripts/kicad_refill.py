#!/usr/bin/env python3
"""Refill every copper zone of a board with KiCad's own filler.

Usage: kicad_refill.py IN.kicad_pcb OUT.kicad_pcb

Run it with a Python that can import `pcbnew` (the one bundled with
KiCad). bhdl ships its own zone fill and the oracle grades that. This
script throws the shipped fill away and lets KiCad recompute it from
the zone outlines, clearances and priorities, so the sweep can check
that the declared zones and the shipped copper describe the same board.
"""
import sys

import pcbnew


def main() -> int:
    if len(sys.argv) != 3:
        print(__doc__, file=sys.stderr)
        return 2
    board = pcbnew.LoadBoard(sys.argv[1])
    zones = board.Zones()
    if not pcbnew.ZONE_FILLER(board).Fill(zones):
        print("zone fill failed", file=sys.stderr)
        return 1
    pcbnew.SaveBoard(sys.argv[2], board)
    print(f"refilled {len(zones)} zone(s)")
    return 0


if __name__ == "__main__":
    sys.exit(main())
