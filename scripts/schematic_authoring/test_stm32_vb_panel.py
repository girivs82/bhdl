"""Layout source for tests/circuits/realistic/test_stm32_vb_panel.bhdl.

Regenerate with: scripts/schematic_authoring/draw.sh test_stm32_vb_panel
"""
from sch_author import Sheet, V, write

T={}
T["decap_tap"]=dict(parts=[dict(inst="$c",at=[0,6],rot=90)],wires=[[[0,0],"$c.1"]],flags=[dict(at="$c.2",len=1)])
# LED indicator column standing on a port line: the line arrives at the
# origin, the LED and its series resistor rise to VDD, the pull-up sits beside.
T["led_col"]=dict(parts=[dict(inst="$d",at=[0,-6],rot=90),dict(inst="$r",at=[0,-16],rot=90),dict(inst="$pu",at=[9,-8],rot=270)],
  wires=[[[0,0],"$d.K"],["$d.A","$r.2"],[[0,-1],[9,-1],"$pu.1"]],
  flags=[dict(at="$r.1",len=1),dict(at="$pu.2",len=1)])

a=Sheet("Supply and system",[190,100])
a.box("SUPPLY · DECOUPLING",8,14,182,54); a.box("RESET · BOOT · CLOCK",8,58,182,90)
caps=["mcu_C_bulk","mcu_C_vdd1","mcu_C_vdd2","mcu_C_vdd3","mcu_C_vdd4","mcu_C_vdd5","mcu_C_vbat","mcu_C_vdda1","mcu_C_vdda2","mcu_C_vref1","mcu_C_vref2"]
xs=[24+9*i for i in range(len(caps))]
a.part("mcu",140,24,unit="PWR",w=18,label="above")
a.wire((16,26),*[(x,26) for x in xs],(132,26),"mcu.VDD_1"); a.flag((16,26),net="VDD",len=3)
for c_,x in zip(caps,xs): a.use("decap_tap",(x,26),c=c_)
a.wire((132,26),"^mcu.VDDA"); a.wire((132,26),"^mcu.VREF_P"); a.wire((132,26),"^mcu.VBAT")
for pn in ("VSS_1","VSSA","VREF_N"): a.gnd("mcu."+pn,2)
a.part("mcu",140,64,unit="SYS",label="above")
V(a,"mcu_R_nrst",120,62); V(a,"mcu_C_nrst",108,72)
a.wire("mcu.NRST",(120,66),(108,66),(98,66)); a.wire("mcu_R_nrst.2",(120,66)); a.wire((108,66),"mcu_C_nrst.1")
a.flag("mcu_R_nrst.1",len=1); a.gnd("mcu_C_nrst.2"); a.flag((98,66),net="mcu_NRST",dir="left",len=3,style="label")

b=Sheet("GPIO ports",[214,124])
b.box("PORT A · WAKE BUTTON · SWD",8,12,80,58); b.box("PORT C · RTC LED",8,62,80,112)
b.box("PORT D · USART3 HEADER",84,12,206,58); b.box("PORT E · STATUS BAR",84,62,206,112); 
b.part("mcu",18,20,unit="PA",label="above")
V(b,"r_wkup",40,18); b.wire("mcu.PA0",(40,22),"J_BTN.1"); b.wire("r_wkup.2",(40,22)); b.flag("r_wkup.1",len=1)
b.flag((50,22),net="WKUP",dir="up",style="label")
b.part("J_BTN",62,20,symbol="box",w=6,pins=dict(left=["1","2","3"]),label="above")
b.wire("J_BTN.2",(56,24),(56,28)); b.wire("J_BTN.3",(56,26)); b.gnd((56,28))
b.part("J_SWD",64,44,symbol="box",w=6,pins=dict(left=["1","2","3","4"]),label="above")
b.wire("mcu.PA13",(38,48),"J_SWD.2"); b.wire("mcu.PA14",(48,50),"J_SWD.3")
b.part("pullcfg_mcu_pa13",38,44,270); b.wire("pullcfg_mcu_pa13.1",(38,48)); b.flag("pullcfg_mcu_pa13.2",len=1)
V(b,"pullcfg_mcu_pa14",48,54); b.wire("pullcfg_mcu_pa14.1",(48,50)); b.flag("pullcfg_mcu_pa14.2",dir="down",len=1,style="label")
b.flag((54,48),net="auto_mcu_PA13",dir="up",style="label"); b.flag((56,50),net="auto_mcu_PA14",dir="down",style="label")
b.wire("J_SWD.1",(58,46)); b.flag((58,46),net="VDD",len=3); b.wire("J_SWD.4",(58,52)); b.gnd((58,52),2)
b.part("mcu",18,98,unit="PC",unused="hide",label="above")
b.part("d_rtc",50,100,180); b.part("r_rtc",62,100,180)
b.wire("mcu.PC13",(38,100),"d_rtc.K"); b.wire("d_rtc.A","r_rtc.2"); b.wire("r_rtc.1",(70,100)); b.flag((70,100),net="VDD",len=2)
b.part("pullcfg_mcu_pc13",38,94,270); b.wire("pullcfg_mcu_pc13.1",(38,100)); b.flag("pullcfg_mcu_pc13.2",len=1)
b.part("mcu",92,36,unit="PD",unused="hide",label="above")
b.part("J_COM",150,34,symbol="box",w=6,pins=dict(left=["1","2","3","4"]),label="above")
b.wire("mcu.PD8",(112,38),"J_COM.2"); b.wire("mcu.PD9",(124,40),"J_COM.3")
b.part("pullcfg_mcu_pd8",112,34,270); b.wire("pullcfg_mcu_pd8.1",(112,38)); b.flag("pullcfg_mcu_pd8.2",len=1)
V(b,"pullcfg_mcu_pd9",124,44); b.wire("pullcfg_mcu_pd9.1",(124,40)); b.flag("pullcfg_mcu_pd9.2",dir="down",len=1,style="label")
b.flag((132,38),net="auto_mcu_PD8",dir="up",style="label"); b.flag((134,40),net="auto_mcu_PD9",dir="down",style="label")
b.wire("J_COM.1",(142,36)); b.flag((142,36),net="VDD",len=3); b.wire("J_COM.4",(142,42)); b.gnd((142,42),2)
b.part("mcu",92,88,unit="PE",unused="hide",label="above")
for i,(n,x) in enumerate(zip((8,9,10,11),(114,134,154,174))):
    y=90+2*i
    b.wire(f"mcu.PE{n}",(x,y),(x,87)); b.use("led_col",(x,88),d=f"d_e{n}",r=f"r_e{n}",pu=f"pullcfg_mcu_pe{n}")

write([a,b],{"auto_mcu_PA13":"SWDIO","auto_mcu_PA14":"SWCLK","auto_mcu_PD8":"USART3_TX","auto_mcu_PD9":"USART3_RX","mcu_NRST":"NRST"},T)
