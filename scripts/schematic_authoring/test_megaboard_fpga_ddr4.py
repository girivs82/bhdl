"""Layout source for tests/circuits/realistic/test_megaboard_fpga_ddr4.bhdl.

Regenerate with: scripts/schematic_authoring/draw.sh test_megaboard_fpga_ddr4
"""
from sch_author import Sheet, V, write

T={}
T["decap_tap"]=dict(parts=[dict(inst="$c",at=[0,6],rot=90)],wires=[[[0,0],"$c.1"]],flags=[dict(at="$c.2",len=1)])
T["decap_pwr"]=dict(parts=[dict(inst="$c",at=[0,3],rot=90)],flags=[dict(at="$c.1",len=1),dict(at="$c.2",len=1)])
# One TPS54302 buck stage. Origin is the controller's top-left corner; the
# input rail arrives at [-28,2] and the output rail leaves at [58,2].
T["buck"]=dict(
  parts=[dict(inst="$u",at=[0,0],symbol="box",w=12,pins=dict(left=["VIN","","","","EN"],right=["SW","","","","FB"],top=["BOOT"],bottom=["GND"])),
         dict(inst="$cin",at=[-20,6],rot=90), dict(inst="$cb",at=[20,-1],rot=90,label="left"), dict(inst="$l",at=[30,2]),
         dict(inst="$rt",at=[42,6],rot=90), dict(inst="$rb",at=[42,14],rot=90), dict(inst="$co",at=[52,6],rot=90)],
  wires=[[[-28,2],[-20,2],[-10,2],"$u.VIN"],[[-20,2],"$cin.1"],["$u.BOOT","dy=-2","$cb.1"],
         ["$u.SW","$cb.2","$l.1"],["$l.2",[42,2],[52,2],[58,2]],[[42,2],"$rt.1"],["$rt.2",[42,10],"$rb.1"],["$u.FB",[42,10]],[[52,2],"$co.1"]],
  flags=[dict(at="$u.GND",len=1),dict(at="$cin.2",len=1),dict(at="$rb.2",len=1),dict(at="$co.2",len=1),
         dict(at=[-28,2],net="V_PROT",len=3),dict(at=[58,2],net="$out",len=3)])
# RC enable delay hung between the input rail and EN (same origin as "buck").
T["en_rc"]=dict(parts=[dict(inst="$r",at=[-10,6],rot=90),dict(inst="$c",at=[-10,14],rot=90,label="left")],
  wires=[[[-10,2],"$r.1"],["$r.2",[-10,10],"$c.1"],["$u.EN",[-10,10]]],flags=[dict(at="$c.2",len=1)])

# ───────── Sheet: input protection ─────────
p=Sheet("Input protection",[212,106])
p.box("12 V INPUT · eFUSE · UV/OV WINDOW",8,20,128,66)
p.box("PROTECTED-RAIL BULK CAPACITANCE",8,70,204,96)
p.part("u_v_prot_u",60,30,symbol="box",w=14,pins=dict(left=["IN","","","","UVLO","","","","OVP"],right=["OUT","","","","","","FLT","","ILIM"],bottom=["GND"]),label="above")
p.wire((24,32),(40,32),"u_v_prot_u.IN"); p.flag((24,32),net="V12",dir="left",len=4,style="port")
V(p,"u_v_prot_R_str_top",40,36); V(p,"u_v_prot_R_str_mid",40,44); V(p,"u_v_prot_R_str_bot",40,52)
p.wire((40,32),"u_v_prot_R_str_top.1"); p.wire("u_v_prot_R_str_top.2",(40,40),"u_v_prot_R_str_mid.1"); p.wire("u_v_prot_u.UVLO",(40,40))
p.wire("u_v_prot_R_str_mid.2",(40,48),"u_v_prot_R_str_bot.1"); p.wire("u_v_prot_u.OVP",(40,48)); p.gnd("u_v_prot_R_str_bot.2")
p.gnd("u_v_prot_u.GND")
V(p,"u_v_prot_R_ilim",84,52); p.wire("u_v_prot_u.ILIM",(84,48),"u_v_prot_R_ilim.1"); p.gnd("u_v_prot_R_ilim.2")
p.part("pullreq_up_auto_u_v_prot_flt",94,40,270)
p.wire("u_v_prot_u.FLT",(94,44),(104,44)); p.wire("pullreq_up_auto_u_v_prot_flt.1",(94,44)); p.flag("pullreq_up_auto_u_v_prot_flt.2",len=1)
p.flag((104,44),net="auto_u_v_prot_FLT",dir="right",len=3,style="port")
p.wire("u_v_prot_u.OUT",(108,32),(118,32)); p.use("decap_tap",(108,32),c="u_v_prot_C_out"); p.flag((118,32),net="V_PROT",len=3)
xs=[24+10*i for i in range(17)]
p.wire((16,78),*[(x,78) for x in xs]); p.flag((16,78),net="V_PROT",len=3)
for i,x in enumerate(xs): p.use("decap_tap",(x,78),c=f"seqbulk_v_prot_{i+1}")

# ───────── Sheet: bias rails ─────────
r=Sheet("Bias rails",[208,102])
cells={"v18":(40,24,"V18"),"vpp":(140,24,"VPP"),"vtt":(40,64,"VTT")}
r.box("1.8 V AUX · TPS54302",6,14,102,50); r.box("2.5 V VPP · TPS54302",106,14,202,50)
r.box("0.6 V VTT · TPS54302",6,54,102,90); r.box("1.2 V VDDQ · TPS54560",106,54,202,94)
for k,(x,y,out) in cells.items():
    a=f"u_{k}_"
    r.use("buck",(x,y),u=a+"u",cin=a+"C_in",cb=a+"C_boot",l=a+"L_out",rt=a+"R_top",rb=a+"R_bot",co=a+"C_out",out=out)
r.use("en_rc",(40,24),u="u_v18_u",r="seqr_u_v18",c="seqc_u_v18")
r.use("en_rc",(40,64),u="u_vtt_u",r="seq_vtt_r",c="seq_vtt_c")
r.wire("u_vpp_u.EN",(130,34),(130,26))
# TPS54560 (1.2 V): same shape plus RT resistor, catch diode and an enable taken from V18
x,y=144,64; a="u_v12q_"
r.part(a+"u",x,y,symbol="box",w=12,pins=dict(left=["VIN","","","","EN","","RT"],right=["SW","","","","","","FB"],top=["BOOT"],bottom=["GND"]))
V(r,a+"C_in",x-30,y+6); r.wire((x-36,y+2),(x-30,y+2),a+"u.VIN"); r.wire((x-30,y+2),a+"C_in.1"); r.gnd(a+"C_in.2"); r.flag((x-36,y+2),net="V_PROT",len=3)
r.part("seqr_u_v12q",x-18,y+10); V(r,"seqc_u_v12q",x-10,y+14,label="left")
r.wire("seqr_u_v12q.2",(x-10,y+10),a+"u.EN"); r.wire((x-10,y+10),"seqc_u_v12q.1"); r.gnd("seqc_u_v12q.2")
r.flag("seqr_u_v12q.1",dir="left",len=2,style="label")
V(r,a+"R_rt",x-4,y+19); r.wire(a+"u.RT","dx=-2",a+"R_rt.1"); r.gnd(a+"R_rt.2")
V(r,a+"C_boot",x+18,y-1,label="left"); r.wire(a+"u.BOOT","dy=-2",a+"C_boot.1")
r.part(a+"D_catch",x+24,y+6,270); r.part(a+"L_out",x+34,y+2)
r.wire(a+"u.SW",a+"C_boot.2",(x+24,y+2),a+"L_out.1"); r.wire((x+24,y+2),a+"D_catch.K"); r.gnd(a+"D_catch.A")
V(r,a+"R_top",x+44,y+7); V(r,a+"R_bot",x+44,y+18); V(r,a+"C_out",x+52,y+6)
r.wire(a+"L_out.2",(x+44,y+2),(x+52,y+2),(x+56,y+2)); r.wire((x+44,y+2),a+"R_top.1"); r.wire(a+"R_top.2",(x+44,y+14),a+"R_bot.1"); r.wire(a+"u.FB",(x+44,y+14))
r.wire((x+52,y+2),a+"C_out.1"); r.gnd(a+"R_bot.2"); r.gnd(a+"C_out.2"); r.gnd(a+"u.GND"); r.flag((x+56,y+2),net="V12Q",len=3)

# ───────── Sheet: core rail ─────────
c=Sheet("Core rail",[180,84])
c.box("0.85 V VCCINT · SYNCHRONOUS BUCK CONTROLLER",8,16,172,74)
c.part("u_vccint",50,30,symbol="box",w=14,pins=dict(left=["VIN","","EN","","VCC","","COMP"],right=["HO","HB","","","SW","","LO","","FB","","VOUT"],bottom=["GND"]),label="above")
c.wire((24,32),(32,32),"u_vccint.VIN"); c.flag((24,32),net="V_PROT",len=3); c.use("decap_tap",(32,32),c="u_vccint_C_in")
V(c,"u_vccint_C_vcc_cap",42,44,label="left"); c.wire("u_vccint.VCC",(42,40),"u_vccint_C_vcc_cap.1"); c.gnd("u_vccint_C_vcc_cap.2"); c.gnd("u_vccint.GND")
V(c,"u_vccint_C_hb",72,37); c.wire("u_vccint.HB","u_vccint_C_hb.1")
c.part("u_vccint_M_hs",92,32); c.part("u_vccint_M_ls",92,48)
c.wire("u_vccint.HO","u_vccint_M_hs.G"); c.wire("u_vccint.LO",(82,44),(82,48),"u_vccint_M_ls.G")
c.wire("u_vccint.SW","u_vccint_C_hb.2",(92,40),"u_vccint_L_out.1"); c.wire("u_vccint_M_hs.S",(92,40),"u_vccint_M_ls.D")
c.flag("u_vccint_M_hs.D",len=2); c.gnd("u_vccint_M_ls.S")
c.part("u_vccint_L_out",104,40)
V(c,"u_vccint_R_top",116,44); V(c,"u_vccint_R_bot",116,52)
c.wire("u_vccint_L_out.2",(116,40),(128,40),(138,40),(148,40),(156,40)); c.wire((116,40),"u_vccint_R_top.1")
c.wire("u_vccint_R_top.2",(116,48),"u_vccint_R_bot.1"); c.gnd("u_vccint_R_bot.2")
c.wire("u_vccint.FB",(72,48),(72,62),(112,62),(112,48),(116,48))
c.wire("u_vccint.VOUT",(68,52),(68,66),(162,66),(162,40),(156,40))
for i,x in ((("u_vccint_C_out"),128),("seqbulk_vccint_1",138),("seqbulk_vccint_2",148)): c.use("decap_tap",(x,40),c=i)
c.flag((156,40),net="VCCINT",len=3)

# ───────── Sheet: FPGA, DDR4, debug ─────────
f=Sheet("FPGA, DDR4 and debug",[214,118])
f.box("FPGA · REFERENCE CLOCK · DEBUG HEADER",8,18,150,68); f.box("DDR4",8,72,112,108); f.box("1.8 V MONITOR",116,72,150,108); f.box("BULK DECOUPLING",154,18,206,108)
f.part("osc",18,36,symbol="box",w=8,pins=dict(right=["OUT"],bottom=["GND"]),label="above"); f.gnd("osc.GND")
f.part("fpga",62,36,symbol="box",w=24,pins=dict(left=["REFCLK"],right=["DBG_A","DBG_B","","DBG_C","DBG_D","","PGOOD_IN"],top=["VCCINT","","","VCCAUX","","","VCCO"],bottom=["GND"]))
f.wire("osc.OUT",(38,38),(48,38),"fpga.REFCLK"); f.use("decap_tap",(38,38),c="C_ck"); f.flag((44,38),net="auto_osc_OUT",dir="up",style="label")
f.wire((48,38),(48,84),"dram.CK")
for pn in ("VCCINT","VCCAUX","VCCO"): f.flag("fpga."+pn,len=2)
f.gnd("fpga.GND")
f.part("hdr",134,36,symbol="box",w=10,pins=dict(left=["SB0","SB1","","RX","TX","","PG","","FLT_N","GND"]),label="above")
for a,b in (("DBG_A","SB0"),("DBG_B","SB1"),("DBG_C","RX"),("DBG_D","TX"),("PGOOD_IN","PG")): f.wire("fpga."+a,"hdr."+b)
f.part("pullcfg_fpga_dbg_a",100,32,270); f.wire("pullcfg_fpga_dbg_a.1",(100,38)); f.flag("pullcfg_fpga_dbg_a.2",len=1)
f.part("pullcfg_fpga_dbg_b",112,32,270); f.wire("pullcfg_fpga_dbg_b.1",(112,40)); f.flag("pullcfg_fpga_dbg_b.2",len=1)
V(f,"pullcfg_fpga_pgood_in",100,56); f.wire((100,50),"pullcfg_fpga_pgood_in.1"); f.gnd("pullcfg_fpga_pgood_in.2")
V(f,"pullreq_down_auto_fpga_pgood_in",112,56); f.wire((112,50),"pullreq_down_auto_fpga_pgood_in.1"); f.gnd("pullreq_down_auto_fpga_pgood_in.2")
f.flag("hdr.FLT_N",dir="left",len=4,style="port"); f.wire("hdr.GND",(130,56),(130,58)); f.gnd((130,58))
f.part("dram",62,80,symbol="box",w=24,pins=dict(left=["","CK","",""],top=["VDD","","VPP","","VTT"],bottom=["GND"]))
for pn in ("VDD","VPP","VTT"): f.flag("dram."+pn,len=2)
f.gnd("dram.GND")
V(f,"bleed_vtt",100,90); f.flag("bleed_vtt.1",len=2); f.gnd("bleed_vtt.2")
V(f,"mon_top",130,86); V(f,"mon_bot",130,94); f.wire("mon_top.2",(130,90),"mon_bot.1"); f.flag("mon_top.1",len=2); f.gnd("mon_bot.2")
f.flag((130,90),net="auto_mon_top_2",dir="right",len=3,style="label")
for i,(a,b) in enumerate((("fpga_CORE_dec1","fpga_CORE_dec2"),("seqbulk_v18_1","seqbulk_v18_2"),("seqbulk_v12q_1","seqbulk_v12q_2"))):
    f.use("decap_pwr",(166,30+28*i),c=a); f.use("decap_pwr",(186,30+28*i),c=b)

# ───────── Overview ─────────
o=Sheet("Overview",[150,84])
B=o.d['blocks']
B.append(dict(sheet="Input protection",at=[14,30],w=18,pins=dict(right=["V_PROT","auto_u_v_prot_FLT"])))
B.append(dict(sheet="Bias rails",at=[60,16],w=14,pins=dict(left=["V_PROT"],right=["V18","V12Q","VPP","VTT"])))
B.append(dict(sheet="Core rail",at=[60,50],w=14,pins=dict(left=["V_PROT"],right=["VCCINT"])))
B.append(dict(sheet="FPGA, DDR4 and debug",at=[112,26],w=26,pins=dict(left=["V18","V12Q","VPP","VTT","","VCCINT","","auto_u_v_prot_FLT"])))
F="FPGA, DDR4 and debug."
o.wire("Input protection.V_PROT","x=46","Bias rails.V_PROT"); o.wire((46,32),"y=52","Core rail.V_PROT")
for i,n in enumerate(("V18","V12Q","VPP","VTT")): o.wire("Bias rails."+n,"x=%d"%(102-4*i),"^"+F+n)
o.wire("Core rail.VCCINT","x=84","^"+F+"VCCINT")
o.wire("Input protection.auto_u_v_prot_FLT","dx=4","y=72","x=104","^"+F+"auto_u_v_prot_FLT")

write([o,p,r,c,f],{"V12":"+12V","auto_osc_OUT":"REFCLK","auto_fpga_DBG_A":"DBG_A","auto_fpga_DBG_B":"DBG_B","auto_fpga_dbg_TX":"DBG_TX",
  "auto_hdr_TX":"DBG_RX","auto_fpga_PGOOD_IN":"PGOOD","auto_u_v_prot_FLT":"FLT_N","auto_mon_top_2":"V18_MON","auto_seqr_u_v18_2":"EN_V18",
  "auto_seqr_u_v12q_2":"EN_V12Q","auto_seq_vtt_r_2":"EN_VTT"},T)
