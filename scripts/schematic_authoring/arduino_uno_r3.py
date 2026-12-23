"""Layout source for tests/circuits/realistic/arduino_uno_r3.bhdl.

Regenerate with: scripts/schematic_authoring/draw.sh arduino_uno_r3
"""
from sch_author import Sheet, V, write

# ───────────────────────── Sheet 1: power ─────────────────────────
p=Sheet("Power",[220,130],-12)
p.box("DC INPUT · 5 V REGULATOR",8,22,122,62)
p.box("3.3 V REGULATOR",124,22,186,62)
p.box("POWER LED",188,22,212,62)
p.box("USB / BARREL POWER SWITCH-OVER",8,80,100,132)
p.box("POWER HEADER",124,80,186,132)
p.part("X1",14,38,symbol="box",w=10,pins=dict(right=["TIP","GND=SLEEVE,SWITCH"]))
p.gnd("X1.SLEEVE",3)
p.part("D1",36,40)
p.wire("X1.TIP","D1.A"); p.flag((30,40),net="DC_IN",dir="up",style="label")
for inst,x in (("PC1",46),("C6",54),("U1_C_in",62)):
    p.use("decap_tap",(x,40),c=inst)
p.wire("D1.K",(46,40),(54,40),(62,40),"U1_u.VIN"); p.flag((42,40),net="VIN",dir="up")
p.part("U1_u",76,38,w=12,label="above")
p.gnd("U1_u.GND")
for inst,x in (("U1_C_out",96),("PC2",104),("C7",112)):
    p.use("decap_tap",(x,40),c=inst)
p.wire("U1_u.VOUT",(96,40),(104,40),(112,40),(118,40),(128,40),(134,40),"U2_u.VIN")
p.flag((118,40),net="VCC_5V",len=3)
p.use("decap_tap",(128,40),c="U2_C_in")
p.part("U2_u",140,38,w=12,label="above")
p.wire("U2_u.EN",(134,42),(134,40)); p.gnd("U2_u.GND")
V(p,"U2_C_bp",158,49); p.wire("U2_u.BP","^U2_C_bp.1"); p.gnd("U2_C_bp.2")
for inst,x in (("U2_C_out",166),("C9",174)):
    p.use("decap_tap",(x,40),c=inst)
p.wire("U2_u.VOUT",(166,40),(174,40),(180,40)); p.flag((180,40),net="VCC_3V3",len=3)
V(p,"R_on",200,40); V(p,"LED_ON",200,49); p.wire("R_on.2","LED_ON.A"); p.flag("R_on.1",len=2); p.gnd("LED_ON.K")
# USB power path
p.part("F1",40,100); p.flag("F1.1",dir="left",len=4,style="port")
p.part("T1",66,100,rot=270,flip=True)
p.wire("F1.2","T1.S"); p.flag((51,100),net="USBVCC",dir="up")
p.wire("T1.D",(78,100)); p.flag((78,100),net="VCC_5V",len=3)
p.part("U5",40,116,unit="A")
p.wire("U5.OUT_A",(66,116),"T1.G")
p.flag("U5.IN_A_N",dir="left",len=3,style="label")
p.flag("U5.V_PLUS",len=2); p.gnd("U5.V_MINUS",2)
V(p,"R10",24,113,label="left"); V(p,"R11",24,121,label="left")
p.wire("R10.2","R11.1")
p.flag("R10.1",dir="up",len=1,style="label"); p.gnd("R11.2")
p.wire("R11.1","U5.IN_A_P"); p.flag((32,118),net="CMP",dir="down",style="label")
# power header
p.part("J_PWR",150,94,symbol="box",w=8,pins=dict(left=["IOREF=2","RESET=3","3V3=4","5V=5","VIN=8","GND=6","GND=7"]))
for n,st in ((2,None),(3,None),(4,None),(5,None),(8,None)):
    p.flag(f"J_PWR.{n}",dir="left",len=4)
p.wire("J_PWR.6","dx=-4","dy=2","J_PWR.7"); p.gnd((144,108),3)

# ───────────────────────── Sheet 2: USB bridge ─────────────────────────
u=Sheet("USB bridge",[216,96],-26)
u.box("USB-C RECEPTACLE · CC · ESD",8,36,86,86)
u.box("ATMEGA16U2 USB-TO-SERIAL BRIDGE",88,36,208,112)
u.part("J_USB",14,56,symbol="box",w=12,pins=dict(right=["VBUS=A4,B4,A9,B9","","D+=A6,B6","D-=A7,B7","","CC1=A5","CC2=B5","","GND=A1,B1,A12,B12","SHIELD=S1"]))
u.flag("J_USB.A4",dir="right",len=2,style="port")
V(u,"R_cc1",44,77); V(u,"R_cc2",36,77)
u.wire("J_USB.A5","R_cc1.1"); u.wire("J_USB.B5","R_cc2.1"); u.gnd("R_cc1.2"); u.gnd("R_cc2.2")
u.wire("J_USB.A1","dx=2","dy=2","J_USB.S1"); u.gnd((30,76),4)
# D+ on y=50, D- on y=64
V(u,"Z1",52,53); u.part("R22A",66,50); u.part("U3_TVS_dp",78,53,rot=270)
u.wire("J_USB.A6",(40,62),(40,50),"Z1.A","R22A.1"); u.wire("R22A.2","U3_TVS_dp.K",(122,50),(122,62),"U3.D_P")
u.gnd("Z1.B"); u.gnd("U3_TVS_dp.A")
V(u,"Z2",52,67); u.part("R22B",66,64); u.part("U3_TVS_dn",78,67,rot=270)
u.wire("J_USB.A7","Z2.A","R22B.1"); u.wire("R22B.2","U3_TVS_dn.K","U3.D_N")
u.gnd("Z2.B"); u.gnd("U3_TVS_dn.A")
u.flag((60,50),net="USB_DP",dir="up",style="label"); u.flag((60,64),net="USB_DM",dir="up",style="label")
L=["D+=D_P","D-=D_N","","","UCAP","","","","","XTAL1","","","XTAL2=PC0","","","","","RESET=PC1"]
R=["MISO=PB3","SCK=PB1","MOSI=PB2","","","RXD1=PD2","","","TXD1=PD3","","","","RXLED=PD4","","","TXLED=PD5","","","","HWB/DTR=PD7"]
u.part("U3",130,60,symbol="box",w=22,pins=dict(left=L,right=R,top=["VCC=VCC,AVCC,UVCC"],bottom=["GND=GND,UGND,PAD"]))
u.gnd("U3.GND")
# decoupling
u.wire("U3.VCC",(141,44),(146,44),"U3_C_vcc.1","U3_C_avcc.1","U3_C_uvcc.1","U3_C_bulk.1")
for inst,x in (("U3_C_vcc",152),("U3_C_avcc",160),("U3_C_uvcc",168),("U3_C_bulk",176)):
    u.use("decap",(x,44),c=inst)
u.flag((146,44),net="VCC_5V",len=3)
# UCAP
V(u,"C10",122,73); V(u,"U3_C_ucap",114,73)
u.wire("U3.UCAP","C10.1","U3_C_ucap.1"); u.gnd("C10.2"); u.gnd("U3_C_ucap.2")
# crystal
V(u,"Y1",104,83); V(u,"R_xt",112,83)
u.part("C11",95,80,rot=180); u.part("C12",95,86,rot=180)
u.wire("U3.XTAL1","R_xt.1","Y1.A","C11.1"); u.wire("U3.PC0","R_xt.2","Y1.B","C12.1")
u.wire("C11.2","C12.2"); u.gnd("C12.2",2)
# reset
V(u,"R_rst2",118,93); u.wire("U3.PC1","R_rst2.2",(112,96)); u.flag("R_rst2.1",len=1)
u.flag((112,96),net="RESET2",dir="left",style="label")
# ICSP2
u.part("ICSP2",196,60,symbol="box",w=8,pins=dict(left=["MISO=1","SCK=3","MOSI=4","","RESET=5","","VCC=2","GND=6"]))
u.wire("U3.PB3","ICSP2.1"); u.wire("U3.PB1","ICSP2.3"); u.wire("U3.PB2","ICSP2.4")
u.flag("ICSP2.5",dir="left",len=4,style="label"); u.flag("ICSP2.2",dir="left",len=3); u.gnd("ICSP2.6",3)
# UART
u.part("R_rx1",166,72,rot=180); u.wire("U3.PD2","R_rx1.2"); u.flag("R_rx1.1",dir="right",len=3,style="port")
u.part("R_tx1",166,78); u.wire("U3.PD3","R_tx1.1"); u.flag("R_tx1.2",dir="right",len=3,style="port")
# LEDs
for r,l,pin,y in (("R_rx2","LED_RX","PD4",86),("R_tx2","LED_TX","PD5",92)):
    u.use("led_row","U3."+pin,r=r,led=l)
u.wire("LED_RX.A",(184,86)); u.wire("LED_TX.A",(184,92),(184,86)); u.flag((184,86),net="VCC_5V",len=3)
# HWB / DTR
V(u,"R_hwb",164,103); u.part("C14",176,100)
u.wire("U3.PD7","R_hwb.1","C14.1"); u.gnd("R_hwb.2"); u.flag("C14.2",dir="right",len=3,style="port")
u.note("DTR auto-reset pulse",170,96)

# ───────────────────────── Sheet 3: MCU ─────────────────────────
m=Sheet("ATmega328P and headers",[188,108],0,-26)
m.box("RESET · RESONATOR · AREF",36,12,79,98)
m.box("ATMEGA328P · SHIELD HEADERS",81,12,138,98)
m.box("ICSP",142,12,206,40)
m.box("I²C PULL-UPS",142,42,206,66)
m.box("PIN-13 LED BUFFER",142,68,206,98)
L=[""]*18; L[1]="RESET=PC6"; L[8]="XTAL1=PB6"; L[11]="XTAL2=PB7"; L[17]="AREF"
R=[f"D{i}=PD{i}" for i in range(8)]+["",""]+[f"D{8+i}=PB{i}" for i in range(6)]+[""]*6+[f"A{i}=PC{i}" for i in range(6)]
R[0]="D0/RX=PD0"; R[1]="D1/TX=PD1"
m.part("U4",84,34,symbol="box",w=18,pins=dict(left=L,right=R,top=["VCC=VCC,AVCC"],bottom=["GND=GND1,GND2"]))
m.gnd("U4.GND1")
m.wire("U4.VCC",(93,22),(98,22),"U4_C_vcc.1","U4_C_avcc.1","U4_C_bulk.1")
for inst,x in (("U4_C_vcc",104),("U4_C_avcc",112),("U4_C_bulk",120)):
    m.use("decap",(x,22),c=inst)
m.flag((98,22),net="VCC_5V",len=3)
# headers: every pin on the left, facing the MCU
m.part("J_D1",126,34,symbol="box",w=6,pins=dict(left=[f"{i}={i+1}" for i in range(8)]))
m.part("J_D2",126,54,symbol="box",w=6,pins=dict(left=[f"{8+i}={i+1}" for i in range(6)]+["AREF=8","SDA=9","SCL=10","GND=7"]))
m.part("J_AD",126,78,symbol="box",w=6,pins=dict(left=[f"A{i}={i+1}" for i in range(6)]))
for i in range(8): m.wire(f"U4.PD{i}",f"J_D1.{i+1}")
for i in range(6): m.wire(f"U4.PB{i}",f"J_D2.{i+1}")
for i in range(6): m.wire(f"U4.PC{i}",f"J_AD.{i+1}")
for y,net in ((36,"auto_R_tx1_2"),(38,"auto_U4_PD1"),(62,"auto_U4_PB3"),(64,"auto_U4_PB4"),(66,"SCK"),(88,"auto_U4_PC4"),(90,"auto_U4_PC5")):
    m.flag((114,y),net=net,dir="up",style="label")
for n in (8,9,10): m.flag(f"J_D2.{n}",dir="left",len=3,style="label")
m.gnd("J_D2.7",2)
# reset network
V(m,"R_rst1",66,35); m.part("D2",56,35,rot=270); V(m,"S1",44,41)
m.wire("U4.PC6","R_rst1.2","D2.A","S1.A"); m.wire("D2.K","R_rst1.1"); m.flag((61,32),net="VCC_5V",len=3)
m.gnd("S1.B"); m.flag((75,38),net="RESET",dir="up",style="label")
# resonator
V(m,"Y2",66,55); m.wire("U4.PB6","Y2.A"); m.wire("U4.PB7","Y2.B"); m.gnd("Y2.GND2",6)
# AREF
V(m,"C13",72,73); V(m,"U4_C_aref",60,73)
m.wire("U4.AREF","C13.1","U4_C_aref.1"); m.gnd("C13.2"); m.gnd("U4_C_aref.2"); m.flag((78,70),net="auto_U4_AREF",dir="up",style="label")
# ICSP1
m.part("ICSP1",172,18,symbol="box",w=8,pins=dict(left=["MISO=1","SCK=3","MOSI=4","RESET=5","VCC=2","GND=6"]))
for n in (1,3,4,5): m.flag(f"ICSP1.{n}",dir="left",len=2,style="label")
m.flag("ICSP1.2",dir="left",len=2); m.gnd("ICSP1.6",3)
# I2C pull-ups
for inst,x in (("U4_R_pu_sda",164),("U4_R_pu_scl",184)):
    m.use("pullup",(x,54),r=inst)
# L LED
m.part("U5",157,84,unit="B",flip=True)
m.flag("U5.IN_B_P",dir="left",len=2,style="label")
m.part("RL1",180,84); m.part("LED_L",192,84)
m.wire("U5.OUT_B",(172,84),"RL1.1"); m.wire((172,84),(172,92),(154,92),(154,86),"U5.IN_B_N")
m.wire("RL1.2","LED_L.A"); m.wire("LED_L.K","dx=4"); m.gnd((199,84),3)

# ───────────────────────── Sheet 0: overview ─────────────────────────
root=Sheet("Overview",[124,86])
M="ATmega328P and headers"; U="USB bridge"
root.d['blocks']=[
 dict(sheet="Power",at=[16,50],w=14,pins=dict(right=["VBUS","VCC_5V"],bottom=["RESET"])),
 dict(sheet=U,at=[70,18],w=28,pins=dict(left=["VBUS","VCC_5V"],right=["RESET"],bottom=["auto_R_tx1_2","","","","auto_U4_PD1"])),
 dict(sheet=M,at=[70,52],w=28,pins=dict(left=["VCC_5V","","",""],top=["auto_R_tx1_2","","","","auto_U4_PD1"],bottom=["RESET"])),
]
root.wire("Power.VBUS","x=46","y=20",U+".VBUS")
root.wire("Power.VCC_5V",M+".VCC_5V"); root.wire((54,54),"y=22",U+".VCC_5V")
root.wire(U+".auto_R_tx1_2",M+".auto_R_tx1_2"); root.wire(U+".auto_U4_PD1",M+".auto_U4_PD1")
root.wire("Power.RESET","y=72","x=84",M+".RESET"); root.wire((84,72),"x=110","^"+U+".RESET")
root.note("Ground is on every sheet and is not drawn here.",16,80)
NET_NAMES={
 "VCC_5V":"+5V","VCC_3V3":"+3V3","auto_R_tx1_2":"D0/RX","auto_U4_PD1":"D1/TX",
 "auto_U4_PB3":"D11/MOSI","auto_U4_PB4":"D12/MISO","SCK":"D13/SCK",
 "auto_U4_PC4":"A4/SDA","auto_U4_PC5":"A5/SCL","auto_U4_AREF":"AREF","USB_DP":"D+","USB_DM":"D−"}
TEMPLATES={
  "decap":     dict(parts=[dict(inst="$c",at=[0,3],rot=90)],flags=[dict(at="$c.2",len=1)]),
  "decap_tap": dict(parts=[dict(inst="$c",at=[0,6],rot=90)],wires=[[[0,0],"$c.1"]],flags=[dict(at="$c.2",len=1)]),
  "led_row":   dict(parts=[dict(inst="$r",at=[12,0],rot=180),dict(inst="$led",at=[24,0],rot=180,flip=True)],
                    wires=[[[0,0],"$r.2"],["$r.1","$led.K"]]),
  "pullup":    dict(parts=[dict(inst="$r",at=[0,0],rot=270)],
                    flags=[dict(at="$r.2",len=2),dict(at="$r.1",dir="down",len=1,style="label")]),
}
write([root,p,u,m],NET_NAMES,TEMPLATES)
