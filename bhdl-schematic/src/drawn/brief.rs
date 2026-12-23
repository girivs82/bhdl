//! The brief — the netlist facts a layout author draws from, and the
//! reference the drawn connectivity is checked against.

use std::collections::BTreeMap;

use bhdl_netlist::netlist::Netlist;
use bhdl_netlist::types::{ConnectionPoint, NetClass, PinDirection};
use serde::Serialize;

#[derive(Debug, Clone, Serialize)]
pub struct NetView {
    pub board: String,
    pub instances: BTreeMap<String, InstView>,
    pub nets: BTreeMap<String, NetInfo>,
    /// Instances that are not parts: of an entity declared `as design`, or
    /// one whose every pin is virtual. They are drawn as the parts inside
    /// them.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub blocks: BTreeMap<String, BlockView>,
}

/// A block of the board's hierarchy that is not itself a part.
#[derive(Debug, Clone, Serialize)]
pub struct BlockView {
    pub entity: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub value: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct InstView {
    pub refdes: String,
    /// `component_class` from the part's own definition ("resistor", …).
    pub class: String,
    /// The entity the instance instantiates.
    pub entity: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub value: String,
    /// Design-block parent, when this part was minted by an expansion.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent: Option<String>,
    /// For a decoupling capacitor the board placed for one part
    /// (`near <part>` in a `decoupling` block, or a `decouple` statement):
    /// that part, as the board names it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub decouples: Option<String>,
    /// FET channel etc. — attributes that pick a symbol variant.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub hints: BTreeMap<String, String>,
    /// Every attribute of the instance: what a symbol's
    /// `body <shape> when <attribute> == "<value>"` is tested against.
    #[serde(skip)]
    pub attrs: BTreeMap<String, String>,
    pub pins: BTreeMap<String, PinView>,
    /// How the part is drawn when its symbol is a shape and not a box: one
    /// entry per unit, with each pin's place relative to the part's `at`
    /// (unrotated, grid units). Empty for boxes and for two-pin parts.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub shapes: Vec<ShapeView>,
}

/// One drawn shape of a part: the whole part, or one unit of it.
#[derive(Debug, Clone, Serialize)]
pub struct ShapeView {
    /// Unit name to give as the placement's `unit`; absent for a
    /// single-symbol part.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unit: Option<String>,
    /// Pin name → [x, y] of the pin's end.
    pub pins: BTreeMap<String, [i32; 2]>,
}

#[derive(Debug, Clone, Serialize)]
pub struct PinView {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub net: Option<String>,
    pub dir: &'static str,
}

#[derive(Debug, Clone, Serialize)]
pub struct NetInfo {
    /// "signal" | "power" | "ground"
    pub class: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub voltage: Option<f64>,
    /// True when a board port anchors this net.
    pub port: bool,
    /// `instance.pin` for every pin on the net.
    pub pins: Vec<String>,
}

/// The part a capacitor was placed for: `placement = "near <part>[.<pin>]"`
/// from a `decoupling` block, or `decap_origin = "decouple <part>.<domain>"`.
fn decoupled_part(attrs: &impl AttrLookup) -> Option<String> {
    let target = attrs
        .attr("placement")
        .and_then(|p| p.strip_prefix("near "))
        .or_else(|| attrs.attr("decap_origin").and_then(|p| p.strip_prefix("decouple ")))?;
    let target = target.trim().strip_prefix("each ").unwrap_or(target.trim());
    let part = target.split(['.', '[']).next().unwrap_or("").trim();
    (!part.is_empty()).then(|| part.to_string())
}

trait AttrLookup {
    fn attr(&self, key: &str) -> Option<&str>;
}

impl<S: std::hash::BuildHasher> AttrLookup for std::collections::HashMap<String, String, S> {
    fn attr(&self, key: &str) -> Option<&str> {
        self.get(key).map(String::as_str)
    }
}

impl AttrLookup for BTreeMap<String, String> {
    fn attr(&self, key: &str) -> Option<&str> {
        self.get(key).map(String::as_str)
    }
}

/// Build the view. Phantom instances (a definition standing in for itself)
/// are not parts and are left out; nets get their declared names, unnamed
/// ones a stable `$n<index>`.
pub fn net_view(netlist: &Netlist, board: &str) -> NetView {
    let mut net_name = std::collections::HashMap::new();
    let mut nets = BTreeMap::new();
    for (idx, (id, net)) in netlist.nets.iter().enumerate() {
        let name = net.name.clone().unwrap_or_else(|| format!("$n{idx}"));
        let (class, voltage) = match net.net_class {
            NetClass::Power { voltage, .. } => ("power", Some(voltage)),
            NetClass::Ground => ("ground", None),
            _ => ("signal", None),
        };
        let port = netlist
            .ports
            .values()
            .any(|p| Some(p.module) == netlist.top_level_module && p.net == Some(id));
        net_name.insert(id, name.clone());
        nets.insert(name, NetInfo { class, voltage, port, pins: Vec::new() });
    }

    let mut instances = BTreeMap::new();
    let mut blocks = BTreeMap::new();
    for (iid, inst) in &netlist.instances {
        let module = netlist.modules.get(inst.definition);
        // A phantom (a definition standing in for itself) is not a part, and
        // neither is a design-block wrapper: its silicon and support parts
        // are instances of their own, on the same nets.
        if module
            .map(|m| {
                m.name == inst.name
                    || m.kind == bhdl_netlist::types::ModuleKind::DesignBlock
                    // Every pin virtual: a composition parent, which owns
                    // no copper (the rule ERC and place-and-route use).
                    || (!m.pins.is_empty() && m.pins.iter().all(|pid| netlist.pins.get(*pid).map_or(true, |p| p.is_virtual)))
            })
            .unwrap_or(false)
        {
            if let Some(m) = module.filter(|m| m.name != inst.name) {
                blocks.insert(inst.name.clone(), BlockView { entity: m.name.clone(), value: crate::v4::svg::value_of(netlist, &inst.name) });
            }
            continue;
        }
        let mut pins = BTreeMap::new();
        for pi in netlist.pin_instances.values().filter(|pi| pi.instance == iid) {
            let Some(pin) = netlist.pins.get(pi.pin_def) else { continue };
            // Trust a pin's net only when the net lists the pin back.
            let net = pi.net.filter(|nid| {
                netlist
                    .nets
                    .get(*nid)
                    .map(|n| n.connections.contains(&ConnectionPoint::PinInstance(pi.id)))
                    .unwrap_or(false)
            });
            let dir = match pin.direction {
                PinDirection::In => "in",
                PinDirection::Out => "out",
                PinDirection::InOut => "inout",
                PinDirection::Power => "power",
                PinDirection::Ground => "ground",
                PinDirection::Passive => "passive",
            };
            pins.insert(
                pin.name.clone(),
                PinView { net: net.and_then(|n| net_name.get(&n).cloned()), dir },
            );
        }
        if pins.values().all(|p| p.net.is_none()) {
            continue;
        }
        let mut hints = BTreeMap::new();
        for key in ["channel", "transistor_type", "color", "part_no", "symbol_variant", "placement"] {
            if let Some(v) = inst.attributes.get(key) {
                hints.insert(key.to_string(), v.clone());
            }
        }
        instances.insert(
            inst.name.clone(),
            InstView {
                refdes: inst.attributes.get("refdes").cloned().unwrap_or_else(|| inst.name.clone()),
                class: inst.attributes.get("component_class").cloned().unwrap_or_default(),
                entity: module.map(|m| m.name.clone()).unwrap_or_default(),
                value: crate::v4::svg::value_of(netlist, &inst.name),
                parent: inst.attributes.get("expansion_parent").cloned(),
                decouples: decoupled_part(&inst.attributes),
                hints,
                attrs: inst.attributes.iter().map(|(k, v)| (k.clone(), v.clone())).collect(),
                pins,
                shapes: Vec::new(),
            },
        );
    }
    for (iname, inst) in &instances {
        for (pname, pin) in &inst.pins {
            if let Some(n) = pin.net.as_ref().and_then(|n| nets.get_mut(n)) {
                n.pins.push(format!("{iname}.{pname}"));
            }
        }
    }
    nets.retain(|_, n| !n.pins.is_empty());
    NetView { board: board.to_string(), instances, nets, blocks }
}
