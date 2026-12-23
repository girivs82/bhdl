//! Netlist → SchematicData extraction logic.
//!
//! This replaces SKALP's entire `provider.ts` parsing layer. BHDL already has
//! a fully synthesized `Netlist` with explicit nets, instances, and pins, so
//! we extract `SchematicData` directly from the netlist slotmaps.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use bhdl_netlist::{
    Netlist, ConnectionPoint, NetClass, PinDirection, PinType, PortDirection,
    InstanceId, PinId, PinInstanceId, NetId,
};

use crate::types::*;
use crate::refdes::{RefDesLut, category_to_prefix};
use crate::sub_layout::{compute_expansion_sub_schematic, compute_cap_bank_sub_schematic, CapBankMember};

/// Extract a `SchematicData` from a BHDL `Netlist` and optional analysis result.
///
/// If `simulation` is provided (from GLACIER DC solver), it is attached to the
/// output `SchematicData` for the JS renderer to use for wire coloring and annotations.
///
/// If `source_path` is provided, a sidecar `.refdes` file is read/written alongside
/// the BHDL source to persist stable reference designator assignments.
///
/// This is the main public API for the Rust extraction layer.
pub fn extract_schematic_data(
    netlist: &Netlist,
    analysis: Option<&bhdl_analyzer::AnalysisResult>,
    simulation: Option<SimulationAnnotations>,
    source_path: Option<&Path>,
) -> Result<SchematicData, String> {
    let top_module_id = netlist.top_level_module
        .ok_or_else(|| "No top-level module in netlist".to_string())?;

    let top_module = netlist.modules.get(top_module_id)
        .ok_or_else(|| "Top-level module not found".to_string())?;

    // --- 1. Collect board-level ports ---
    let mut ports = Vec::new();
    for &port_id in &top_module.ports {
        if let Some(port) = netlist.ports.get(port_id) {
            let direction = match port.direction {
                PortDirection::Input => "in",
                PortDirection::Output => "out",
                PortDirection::InOut => "inout",
                PortDirection::Internal => continue, // skip internal signals
            };
            ports.push(SchematicPort {
                name: port.name.clone(),
                direction: direction.to_string(),
                pin_type: "signal".to_string(),
                width: port.width.unwrap_or(1),
                line: None,
            });
        }
    }

    // --- 2. Build lookup tables for net connections ---
    // Map (InstanceId, PinId) → NetId  and  PinInstanceId → NetId
    let mut pin_inst_to_net: HashMap<PinInstanceId, NetId> = HashMap::new();
    let mut inst_pin_to_net: HashMap<(InstanceId, PinId), NetId> = HashMap::new();
    let mut port_to_net: HashMap<bhdl_netlist::PortId, NetId> = HashMap::new();

    // Also track net names for lookup
    let mut net_names: HashMap<NetId, String> = HashMap::new();
    let mut net_counter = 0;
    // Map (InstanceId, PortId) → NetId for InstancePort connections
    let mut inst_port_to_net: HashMap<(InstanceId, bhdl_netlist::PortId), NetId> = HashMap::new();

    for (net_id, net) in netlist.nets.iter() {
        let net_name = net.name.clone().unwrap_or_else(|| {
            net_counter += 1;
            format!("__net{}", net_counter)
        });
        net_names.insert(net_id, net_name);

        for conn in &net.connections {
            match *conn {
                ConnectionPoint::PinInstance(pi_id) => {
                    pin_inst_to_net.insert(pi_id, net_id);
                }
                ConnectionPoint::InstancePin(inst_id, pin_id) => {
                    inst_pin_to_net.insert((inst_id, pin_id), net_id);
                }
                ConnectionPoint::ModulePort(port_id) => {
                    port_to_net.insert(port_id, net_id);
                }
                ConnectionPoint::InstancePort(inst_id, port_id) => {
                    inst_port_to_net.insert((inst_id, port_id), net_id);
                }
            }
        }
    }

    // --- 3. Classify net types ---
    let mut net_class_map: HashMap<NetId, String> = HashMap::new();
    let mut net_voltage_map: HashMap<NetId, f64> = HashMap::new();
    for (net_id, net) in netlist.nets.iter() {
        let (class_str, voltage) = classify_net(&net.net_class);
        net_class_map.insert(net_id, class_str);
        if let Some(v) = voltage {
            net_voltage_map.insert(net_id, v);
        }
    }

    // --- 4. Collect instances ---
    let mut instances = Vec::new();

    // Determine which instances belong to the top-level module
    let top_instance_ids: Vec<InstanceId> = if top_module.internal_instances.is_empty() {
        // If top module doesn't track instances, use all instances
        netlist.instances.keys().collect()
    } else {
        top_module.internal_instances.clone()
    };

    for &instance_id in &top_instance_ids {
        let instance = match netlist.instances.get(instance_id) {
            Some(inst) => inst,
            None => continue,
        };

        let module_def = match netlist.modules.get(instance.definition) {
            Some(def) => def,
            None => continue,
        };

        let category = categorize_component(&module_def.name, &instance.attributes);

        // Build connections for this instance
        let mut connections = Vec::new();
        let mut found_pins: std::collections::HashSet<String> = std::collections::HashSet::new();

        // Method 1: Use pin instances (preferred — most netlists use this)
        let pin_instances: Vec<_> = netlist.pin_instances.iter()
            .filter(|(_, pi)| pi.instance == instance_id)
            .collect();

        for (pi_id, pi) in &pin_instances {
            let pin_def = match netlist.pins.get(pi.pin_def) {
                Some(p) => p,
                None => continue,
            };

            // Virtual pins don't appear on IC body in schematics
            if pin_def.is_virtual {
                continue;
            }

            // Find which net this pin instance is connected to.
            // Prefer the map (built from net.connections) over pi.net,
            // because pi.net can reference stale/merged net IDs.
            let net_id = pin_inst_to_net.get(pi_id).copied()
                .or(pi.net)
                .filter(|nid| net_names.contains_key(nid)); // skip stale IDs
            let signal = match net_id {
                Some(nid) => net_names.get(&nid).cloned().unwrap_or_default(),
                None => String::new(),
            };

            if signal.is_empty() {
                continue; // unconnected pin
            }

            let direction = determine_pin_direction(
                &pin_def.direction,
                &pin_def.pin_type,
                &pin_def.name,
                net_id.and_then(|nid| net_class_map.get(&nid).map(|s| s.as_str())),
            );

            let pin_type_str = pin_type_to_str(&pin_def.pin_type);

            // Check for display name override from virtual pin expansion
            // (e.g. vpin_display_VOUT → "SW" means show "SW" instead of "VOUT")
            let display_name = instance.attributes
                .get(&format!("vpin_display_{}", pin_def.name))
                .cloned()
                .unwrap_or_else(|| pin_def.name.clone());

            found_pins.insert(pin_def.name.clone());
            connections.push(SchematicConnection {
                port: display_name,
                signal,
                direction: direction.to_string(),
                pin_type: pin_type_str.to_string(),
                pin_direction: Some(raw_pin_dir_str(&pin_def.direction).to_string()),
            });
        }

        // Method 2: Also check InstancePin connections for any pins not found via PinInstance
        for &pin_id in &module_def.pins {
            let pin_def = match netlist.pins.get(pin_id) {
                Some(p) => p,
                None => continue,
            };

            // Virtual pins don't appear on IC body in schematics
            if pin_def.is_virtual {
                continue;
            }

            // Skip pins already found via Method 1
            if found_pins.contains(&pin_def.name) {
                continue;
            }

            let net_id = inst_pin_to_net.get(&(instance_id, pin_id)).copied();
            let signal = match net_id {
                Some(nid) => net_names.get(&nid).cloned().unwrap_or_default(),
                None => String::new(),
            };

            if signal.is_empty() {
                continue; // unconnected pin
            }

            let direction = determine_pin_direction(
                &pin_def.direction,
                &pin_def.pin_type,
                &pin_def.name,
                net_id.and_then(|nid| net_class_map.get(&nid).map(|s| s.as_str())),
            );

            let pin_type_str = pin_type_to_str(&pin_def.pin_type);

            let display_name = instance.attributes
                .get(&format!("vpin_display_{}", pin_def.name))
                .cloned()
                .unwrap_or_else(|| pin_def.name.clone());

            connections.push(SchematicConnection {
                port: display_name,
                signal,
                direction: direction.to_string(),
                pin_type: pin_type_str.to_string(),
                pin_direction: Some(raw_pin_dir_str(&pin_def.direction).to_string()),
            });
        }

        // Method 3: Check InstancePort connections for ports not found via pins
        for &port_id in &module_def.ports {
            if let Some(port) = netlist.ports.get(port_id) {
                if found_pins.contains(&port.name) {
                    continue;
                }

                let net_id = inst_port_to_net.get(&(instance_id, port_id)).copied();
                let signal = match net_id {
                    Some(nid) => net_names.get(&nid).cloned().unwrap_or_default(),
                    None => String::new(),
                };

                if signal.is_empty() {
                    continue;
                }

                let direction = match port.direction {
                    PortDirection::Input => "in",
                    PortDirection::Output => "out",
                    PortDirection::InOut => "in",
                    PortDirection::Internal => continue,
                };

                // Determine pin type from port name heuristic
                let pin_type_str = if port.name.to_uppercase().contains("VCC")
                    || port.name.to_uppercase().contains("VDD")
                    || port.name == "VI" || port.name == "VO"
                    || port.name == "VIN" || port.name == "VOUT"
                {
                    "power"
                } else if port.name.to_uppercase() == "GND" || port.name.to_uppercase() == "VSS" {
                    "ground"
                } else {
                    "signal"
                };

                let raw_dir = match port.direction {
                    PortDirection::Input => "in",
                    PortDirection::Output => "out",
                    PortDirection::InOut => "inout",
                    PortDirection::Internal => "in",
                };
                connections.push(SchematicConnection {
                    port: port.name.clone(),
                    signal,
                    direction: direction.to_string(),
                    pin_type: pin_type_str.to_string(),
                    pin_direction: Some(raw_dir.to_string()),
                });
            }
        }

        // Skip instances with no connections (entity definitions, not real instances)
        if connections.is_empty() {
            continue;
        }

        // Extract meaningful parameters from instance attributes
        // Filter out simulation/stress metadata and expansion internals
        let parameters: Vec<(String, String)> = instance.attributes.iter()
            .filter(|(k, _)| {
                // Keep: value, voltage, named component params
                // Skip: sim_*, stress_*, vpin_*, calculation_method, simulation_enhanced, empty keys
                !k.starts_with("sim_") && !k.starts_with("stress_")
                    && !k.starts_with("vpin_")
                    && !k.starts_with("bank_")
                    && k.as_str() != "calculation_method"
                    && k.as_str() != "simulation_enhanced"
                    && !k.is_empty()
            })
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();

        // Extract expansion metadata for virtual-pin expanded components
        let expansion_parent = instance.attributes.get("vpin_parent").cloned();
        let expansion_role = instance.attributes.get("vpin_role").cloned();
        let schematic_placement = instance.attributes.get("schematic_placement").cloned();
        // Bank-split child → links back to original cap for layout grouping
        let bank_parent = instance.attributes.get("bank_parent").cloned();

        // Extract stage metadata from netlist instance attributes
        let stage_name = instance.attributes.get("stage_name").cloned();
        let stage_order = instance.attributes.get("stage_order")
            .and_then(|s| s.parse::<usize>().ok());
        let stage_rail = instance.attributes.get("stage_rail").cloned();
        // Intent from attributes (expansion children get this from the expander);
        // flow-path lookup in classify_placement_roles may override.
        let intent = instance.attributes.get("intent").cloned();

        // Build symbol hint from analysis result symbol definitions
        let symbol_hint = analysis.and_then(|a| {
            // Try exact entity type name first, then strip generic suffix (e.g., "TPS54331_3V3" → "TPS54331")
            let sym_def = a.symbol_definitions.get(&module_def.name)
                .or_else(|| {
                    // Check if any symbol definition's entity_name is a prefix of this module name
                    // (handles monomorphized types like TPS54331<3.3V> which become TPS54331_3V3)
                    // Only blocks that lay pins out on sides: a
                    // shape-only block (`symbol Res { body resistor; }`)
                    // says nothing about an IC whose name merely starts
                    // with the same letters.
                    a.symbol_definitions.values().find(|sd| {
                        !sd.sides.is_empty() && module_def.name.starts_with(&sd.entity_name)
                    })
                });
            sym_def.map(|sd| {
                use bhdl_common::symbol::{SideEntry, PinSide};
                let pin_sides: HashMap<String, String> = sd.pin_sides()
                    .into_iter()
                    .map(|(name, side)| (name, side.to_string()))
                    .collect();
                let mut groups = Vec::new();
                for sym_side in &sd.sides {
                    for entry in &sym_side.entries {
                        if let SideEntry::Group { label, pins } = entry {
                            groups.push(SchematicPinGroup {
                                side: sym_side.side.to_string(),
                                label: label.clone(),
                                pins: pins.clone(),
                            });
                        }
                    }
                }
                SchematicSymbolHint {
                    body: sd.body_hint.clone(),
                    pin_sides,
                    groups,
                }
            })
        });

        // Compute symbol variant from component_class for specialized rendering
        let symbol_variant = compute_symbol_variant(
            instance.attributes.get("component_class").map(|s| s.as_str()),
            &module_def.name,
        );

        instances.push(SchematicInstance {
            name: instance.name.clone(),
            refdes: None,  // assigned in refdes post-pass below
            entity_type: module_def.name.clone(),
            category,
            connections,
            parameters,
            placement_role: None,  // filled in by classify_placement_roles below
            intent,
            flow_ids: Vec::new(),
            expansion_parent,
            expansion_role,
            schematic_placement,
            bank_parent,
            stage_name,
            stage_order,
            stage_rail,
            symbol_variant,
            symbol: symbol_hint,
            sub_schematic: None,
            line: None,
        });
    }

    // --- 4b. Reference designators: READ the `refdes` attribute the
    // synthesizer's phase-12.7 allocator stamped. The sidecar LUT is only
    // a fallback for netlists that never went through synthesis (unit
    // tests, hand-built netlists) — never a second allocator for stamped
    // instances, or the schematic's R1 and the BOM's R1 could diverge.
    let refdes_by_handle: std::collections::HashMap<String, String> = netlist
        .instances
        .values()
        .filter_map(|i| i.attributes.get("refdes").map(|rd| (i.name.clone(), rd.clone())))
        .collect();
    let lut_path = source_path.map(|p| p.with_extension("bhdl.refdes"));
    let mut lut = lut_path.as_ref()
        .map(|p| RefDesLut::load(p))
        .unwrap_or_default();
    lut.version = 1;
    let mut lut_dirty = false;

    for inst in &mut instances {
        inst.refdes = Some(match refdes_by_handle.get(&inst.name) {
            Some(rd) => rd.clone(),
            None => {
                let prefix = category_to_prefix(&inst.category);
                lut_dirty = true;
                lut.assign(prefix, &inst.name)
            }
        });
    }

    // Persist the LUT only when the fallback actually assigned something.
    if lut_dirty {
        if let Some(ref path) = lut_path {
            if let Err(e) = lut.save(path) {
                log::warn!("Failed to write refdes LUT: {}", e);
            }
        }
    }

    // --- 4c. Build sub-schematics for expansion blocks and cap banks ---
    let mut sub_schematic_children: HashSet<String> = HashSet::new();
    let mut sub_schematic_internal_nets: HashSet<String> = HashSet::new();
    // Computed sub-schematics to attach: parent_name → SubSchematic
    let mut pending_sub_schematics: HashMap<String, SubSchematic> = HashMap::new();

    // Get expansion recipes from analysis result (use empty map as default)
    let empty_recipes = HashMap::new();
    let expansion_recipes = analysis
        .map(|a| &a.expansion_recipes)
        .unwrap_or(&empty_recipes);

    if !expansion_recipes.is_empty() {
        // Find expansion parents: instances that have children pointing at them
        let expansion_parents: Vec<(String, String)> = {
            let child_parents: HashSet<String> = instances.iter()
                .filter_map(|c| c.expansion_parent.clone())
                .collect();
            instances.iter()
                .filter(|inst| child_parents.contains(&inst.name))
                .map(|inst| (inst.name.clone(), inst.entity_type.clone()))
                .collect()
        };

        for (parent_name, parent_entity_type) in &expansion_parents {
            // Find the recipe for this parent's entity type
            let recipe = expansion_recipes.get(parent_entity_type)
                .or_else(|| {
                    // Prefix match for monomorphized types (e.g., "TPS54331_3V3" → "TPS54331")
                    expansion_recipes.iter()
                        .find(|(recipe_name, _)| {
                            parent_entity_type.starts_with(recipe_name.as_str())
                                && parent_entity_type.len() > recipe_name.len()
                                && parent_entity_type.as_bytes()[recipe_name.len()] == b'_'
                        })
                        .map(|(_, r)| r)
                });

            let recipe = match recipe {
                Some(r) => r,
                None => continue,
            };

            // Collect child attributes and refdes
            let prefix = format!("{}_", parent_name);
            let mut child_attrs: HashMap<String, HashMap<String, String>> = HashMap::new();
            let mut child_refdes: HashMap<String, String> = HashMap::new();

            for child in instances.iter().filter(|c| c.expansion_parent.as_deref() == Some(parent_name.as_str())) {
                let local_name = child.name.strip_prefix(&prefix)
                    .unwrap_or(&child.name)
                    .to_string();

                let mut attrs = HashMap::new();
                for (k, v) in &child.parameters {
                    attrs.insert(k.clone(), v.clone());
                }
                if let Some(sp) = &child.schematic_placement {
                    attrs.insert("schematic_placement".to_string(), sp.clone());
                }
                child_attrs.insert(local_name.clone(), attrs);

                if let Some(ref rd) = child.refdes {
                    child_refdes.insert(local_name, rd.clone());
                }

                sub_schematic_children.insert(child.name.clone());
            }

            // Collect parent parameters
            let parent_attrs: HashMap<String, String> = instances.iter()
                .find(|i| i.name == *parent_name)
                .map(|i| i.parameters.iter().cloned().collect())
                .unwrap_or_default();

            let sub = compute_expansion_sub_schematic(
                recipe,
                &parent_attrs,
                &child_attrs,
                &child_refdes,
                simulation.as_ref(),
                parent_name,
            );

            pending_sub_schematics.insert(parent_name.clone(), sub);

            // Collect internal nets
            for (_, net) in netlist.nets.iter() {
                if let Some(ref name) = net.name {
                    if name.starts_with(&prefix) {
                        let all_internal = net.connections.iter().all(|conn| {
                            match conn {
                                ConnectionPoint::PinInstance(pi_id) => {
                                    netlist.pin_instances.get(*pi_id)
                                        .and_then(|pi| netlist.instances.get(pi.instance))
                                        .map(|inst| {
                                            sub_schematic_children.contains(&inst.name)
                                                || inst.name == *parent_name
                                        })
                                        .unwrap_or(true)
                                }
                                ConnectionPoint::InstancePin(inst_id, _) => {
                                    netlist.instances.get(*inst_id)
                                        .map(|inst| {
                                            sub_schematic_children.contains(&inst.name)
                                                || inst.name == *parent_name
                                        })
                                        .unwrap_or(true)
                                }
                                _ => false,
                            }
                        });
                        if all_internal {
                            sub_schematic_internal_nets.insert(name.clone());
                        }
                    }
                }
            }
        }
    }

    // Build cap bank sub-schematics
    {
        // Group caps by stage_name + stage_rail
        let mut cap_groups: HashMap<(String, String), Vec<usize>> = HashMap::new();
        for (idx, inst) in instances.iter().enumerate() {
            if sub_schematic_children.contains(&inst.name) { continue; }
            if inst.category != "capacitor" { continue; }
            if let (Some(stage), Some(rail)) = (&inst.stage_name, &inst.stage_rail) {
                cap_groups.entry((stage.clone(), rail.clone()))
                    .or_default()
                    .push(idx);
            }
        }

        // Also group bank children with their parents
        let mut bank_groups: HashMap<String, Vec<usize>> = HashMap::new();
        for (idx, inst) in instances.iter().enumerate() {
            if sub_schematic_children.contains(&inst.name) { continue; }
            if let Some(ref bp) = inst.bank_parent {
                bank_groups.entry(bp.clone()).or_default().push(idx);
            }
        }

        // For each cap group with 2+ members, create a cap bank sub-schematic
        for ((stage_name, _rail), indices) in &cap_groups {
            if indices.len() < 2 { continue; }

            // Collect all caps in this group (including bank children)
            let mut all_indices: Vec<usize> = indices.clone();
            for &idx in indices {
                let inst_name = &instances[idx].name;
                if let Some(children) = bank_groups.get(inst_name) {
                    for &child_idx in children {
                        if !all_indices.contains(&child_idx) {
                            all_indices.push(child_idx);
                        }
                    }
                }
            }

            // Build CapBankMember list
            let caps: Vec<CapBankMember> = all_indices.iter()
                .map(|&idx| {
                    let inst = &instances[idx];
                    CapBankMember {
                        name: inst.name.clone(),
                        value: inst.parameters.iter()
                            .find(|(k, _)| k == "value")
                            .map(|(_, v)| v.clone()),
                        refdes: inst.refdes.clone(),
                        is_parent: inst.bank_parent.is_none(),
                        bank_parent: inst.bank_parent.clone(),
                    }
                })
                .collect();

            let sub = compute_cap_bank_sub_schematic(&caps, stage_name, simulation.as_ref());

            // Attach sub-schematic to the first cap (lead instance)
            let lead_name = instances[all_indices[0]].name.clone();
            pending_sub_schematics.insert(lead_name, sub);

            // Mark all other caps as absorbed children
            for &idx in &all_indices[1..] {
                sub_schematic_children.insert(instances[idx].name.clone());
            }
        }
    }

    // Rename cap bank lead instance connections to match sub-schematic port names.
    // Cap banks have ports named "signal" and "GND", but the lead cap's connections
    // use pin names "1" and "2". We need them to match so wire routing can find ports.
    let gnd_net_names: HashSet<String> = netlist.nets.iter()
        .filter(|(_, n)| matches!(n.net_class, NetClass::Ground))
        .filter_map(|(nid, _)| net_names.get(&nid).cloned())
        .collect();
    for (lead_name, sub) in &pending_sub_schematics {
        if sub.kind != SubSchematicKind::CapBank { continue; }
        if let Some(inst) = instances.iter_mut().find(|i| i.name == *lead_name) {
            for conn in &mut inst.connections {
                if conn.pin_type == "ground" || gnd_net_names.contains(&conn.signal) {
                    conn.port = "GND".to_string();
                } else {
                    conn.port = "signal".to_string();
                }
            }
        }
    }

    // Build a set of instance names that will have sub-schematics (for net endpoint remapping)
    let sub_schematic_parents: HashSet<String> = pending_sub_schematics.keys().cloned().collect();

    // Build child → parent mapping for net endpoint remapping.
    // When a child's connection to an external net is removed, we remap it to
    // the parent instance at the corresponding sub-schematic port.
    let mut child_to_parent: HashMap<String, String> = HashMap::new();
    for inst in instances.iter() {
        if let Some(ref parent) = inst.expansion_parent {
            if sub_schematic_children.contains(&inst.name) {
                child_to_parent.insert(inst.name.clone(), parent.clone());
            }
        }
        if let Some(ref bp) = inst.bank_parent {
            if sub_schematic_children.contains(&inst.name) {
                child_to_parent.insert(inst.name.clone(), bp.clone());
            }
        }
    }

    // Build net → sub-schematic port mapping.
    // For each parent with a sub-schematic, figure out which global nets correspond
    // to which external ports. We do this by looking at the parent IC's connections:
    // the parent connects to some nets directly. Then children extend connections
    // to additional external nets (e.g., inductor output → VOUT rail).
    // The mapping: (parent_name, net_name) → port_name
    let mut parent_net_to_port: HashMap<(String, String), String> = HashMap::new();
    {
        // First: map parent IC's own connections
        let parent_names: HashSet<String> = instances.iter()
            .filter(|i| pending_sub_schematics.contains_key(&i.name) || i.sub_schematic.is_some())
            .map(|i| i.name.clone())
            .collect();
        for inst in instances.iter() {
            if !parent_names.contains(&inst.name) { continue; }
            for conn in &inst.connections {
                parent_net_to_port.insert(
                    (inst.name.clone(), conn.signal.clone()),
                    conn.port.clone(),
                );
            }
        }

        // Second: for children's external-facing connections, find which sub-schematic
        // port they map to. The port is determined by the net's role:
        // - GND net → "GND" port
        // - Same as parent's VIN → "VIN" port
        // - Otherwise (output rail) → "VOUT" port
        let gnd_nets: HashSet<String> = netlist.nets.iter()
            .filter(|(_, n)| matches!(n.net_class, NetClass::Ground))
            .filter_map(|(nid, _)| net_names.get(&nid).cloned())
            .collect();

        for child in instances.iter() {
            let parent_name = match child_to_parent.get(&child.name) {
                Some(p) => p.clone(),
                None => continue,
            };
            for conn in &child.connections {
                let net_name = &conn.signal;
                // Skip internal nets
                if sub_schematic_internal_nets.contains(net_name) { continue; }
                // Skip if parent already has this net mapped
                let key = (parent_name.clone(), net_name.clone());
                if parent_net_to_port.contains_key(&key) { continue; }

                // Determine port name
                let port_name = if gnd_nets.contains(net_name) {
                    "GND".to_string()
                } else if parent_net_to_port.values().any(|p| p == "VIN")
                    && parent_net_to_port.iter().any(|(k, v)| k.0 == parent_name && v == "VIN" && k.1 == *net_name) {
                    "VIN".to_string()
                } else {
                    // External net not on parent → likely output rail → VOUT
                    "VOUT".to_string()
                };

                parent_net_to_port.insert(key, port_name);
            }
        }
    }

    // Apply computed sub-schematics to their parent instances
    for inst in instances.iter_mut() {
        if let Some(sub) = pending_sub_schematics.remove(&inst.name) {
            inst.sub_schematic = Some(sub);
        }
    }

    // Add synthetic connections to parent instances for external nets from children
    for inst in instances.iter_mut() {
        if inst.sub_schematic.is_none() { continue; }
        for ((pname, net_name), port_name) in &parent_net_to_port {
            if *pname != inst.name { continue; }
            // Only add if parent doesn't already have this connection
            let already_has = inst.connections.iter()
                .any(|c| c.signal == *net_name);
            if already_has { continue; }
            inst.connections.push(SchematicConnection {
                port: port_name.clone(),
                signal: net_name.clone(),
                direction: if port_name == "VOUT" { "out".to_string() } else { "in".to_string() },
                pin_type: if port_name == "GND" { "ground".to_string() } else { "power".to_string() },
                pin_direction: Some(if port_name == "VOUT" { "out".to_string() } else { "in".to_string() }),
            });
        }
    }

    // Remove sub-schematic children from the instance list
    instances.retain(|inst| !sub_schematic_children.contains(&inst.name));

    // --- 5. Build nets ---
    let mut nets = Vec::new();

    for (net_id, net) in netlist.nets.iter() {
        let net_name = net_names.get(&net_id).cloned().unwrap_or_default();

        // Skip nets that are internal to a sub-schematic
        if sub_schematic_internal_nets.contains(&net_name) {
            continue;
        }

        let (net_class_str, voltage) = classify_net(&net.net_class);

        // Determine driver and sinks from connection points
        let mut driver: Option<SchematicEndpoint> = None;
        let mut sinks: Vec<SchematicEndpoint> = Vec::new();

        for conn in &net.connections {
            match *conn {
                ConnectionPoint::ModulePort(port_id) => {
                    if let Some(port) = netlist.ports.get(port_id) {
                        let ep = SchematicEndpoint {
                            endpoint_type: "entity_port".to_string(),
                            name: String::new(),
                            port: port.name.clone(),
                        };
                        match port.direction {
                            PortDirection::Input => {
                                // Board input port drives into the design
                                if driver.is_none() { driver = Some(ep); } else { sinks.push(ep); }
                            }
                            PortDirection::Output => {
                                sinks.push(ep);
                            }
                            _ => { sinks.push(ep); }
                        }
                    }
                }
                ConnectionPoint::PinInstance(pi_id) => {
                    if let Some(pi) = netlist.pin_instances.get(pi_id) {
                        if let Some(inst) = netlist.instances.get(pi.instance) {
                            // Remap sub-schematic children to their parent instance
                            if sub_schematic_children.contains(&inst.name) {
                                if let Some(parent_name) = child_to_parent.get(&inst.name) {
                                    let key = (parent_name.clone(), net_name.clone());
                                    if let Some(port) = parent_net_to_port.get(&key) {
                                        // Only add if parent not already present as endpoint
                                        let parent_already = driver.as_ref().map_or(false, |d| d.name == *parent_name && d.port == *port)
                                            || sinks.iter().any(|s| s.name == *parent_name && s.port == *port);
                                        if !parent_already {
                                            let ep = SchematicEndpoint {
                                                endpoint_type: "instance".to_string(),
                                                name: parent_name.clone(),
                                                port: port.clone(),
                                            };
                                            sinks.push(ep);
                                        }
                                    }
                                }
                                continue;
                            }
                            if let Some(pin) = netlist.pins.get(pi.pin_def) {
                                if pin.is_virtual {
                                    continue; // Virtual pins don't appear as net endpoints
                                }
                                // Use display name override if set by virtual pin expansion
                                let port_name = inst.attributes
                                    .get(&format!("vpin_display_{}", pin.name))
                                    .cloned()
                                    .unwrap_or_else(|| pin.name.clone());
                                // For sub-schematic parents, remap pin names to sub-schematic port names
                                let port_name = if sub_schematic_parents.contains(&inst.name) {
                                    let key = (inst.name.clone(), net_name.clone());
                                    parent_net_to_port.get(&key).cloned().unwrap_or(port_name)
                                } else {
                                    port_name
                                };
                                let ep = SchematicEndpoint {
                                    endpoint_type: "instance".to_string(),
                                    name: inst.name.clone(),
                                    port: port_name,
                                };
                                // A pin drives if its direction is Out, or if it's a
                                // Power-typed pin that isn't explicitly an input
                                // (e.g., power symbol output vs regulator input).
                                let is_driver = matches!(pin.direction, PinDirection::Out)
                                    || (matches!(pin.pin_type, PinType::Power)
                                        && !matches!(pin.direction, PinDirection::In));
                                if is_driver && driver.is_none() {
                                    driver = Some(ep);
                                } else {
                                    sinks.push(ep);
                                }
                            }
                        }
                    }
                }
                ConnectionPoint::InstancePin(inst_id, pin_id) => {
                    if let Some(inst) = netlist.instances.get(inst_id) {
                        // Remap sub-schematic children to their parent
                        if sub_schematic_children.contains(&inst.name) {
                            if let Some(parent_name) = child_to_parent.get(&inst.name) {
                                let key = (parent_name.clone(), net_name.clone());
                                if let Some(port) = parent_net_to_port.get(&key) {
                                    let parent_already = driver.as_ref().map_or(false, |d| d.name == *parent_name && d.port == *port)
                                        || sinks.iter().any(|s| s.name == *parent_name && s.port == *port);
                                    if !parent_already {
                                        let ep = SchematicEndpoint {
                                            endpoint_type: "instance".to_string(),
                                            name: parent_name.clone(),
                                            port: port.clone(),
                                        };
                                        sinks.push(ep);
                                    }
                                }
                            }
                            continue;
                        }
                        if let Some(pin) = netlist.pins.get(pin_id) {
                            if pin.is_virtual {
                                continue; // Virtual pins don't appear as net endpoints
                            }
                            let port_name = inst.attributes
                                .get(&format!("vpin_display_{}", pin.name))
                                .cloned()
                                .unwrap_or_else(|| pin.name.clone());
                            // For sub-schematic parents, remap pin names to sub-schematic port names
                            let port_name = if sub_schematic_parents.contains(&inst.name) {
                                let key = (inst.name.clone(), net_name.clone());
                                parent_net_to_port.get(&key).cloned().unwrap_or(port_name)
                            } else {
                                port_name
                            };
                            let ep = SchematicEndpoint {
                                endpoint_type: "instance".to_string(),
                                name: inst.name.clone(),
                                port: port_name,
                            };
                            let is_driver = matches!(pin.direction, PinDirection::Out)
                                || (matches!(pin.pin_type, PinType::Power)
                                    && !matches!(pin.direction, PinDirection::In));
                            if is_driver && driver.is_none() {
                                driver = Some(ep);
                            } else {
                                sinks.push(ep);
                            }
                        }
                    }
                }
                ConnectionPoint::InstancePort(inst_id, port_id) => {
                    if let Some(inst) = netlist.instances.get(inst_id) {
                        // Remap sub-schematic children to their parent
                        if sub_schematic_children.contains(&inst.name) {
                            if let Some(parent_name) = child_to_parent.get(&inst.name) {
                                let key = (parent_name.clone(), net_name.clone());
                                if let Some(port) = parent_net_to_port.get(&key) {
                                    let parent_already = driver.as_ref().map_or(false, |d| d.name == *parent_name && d.port == *port)
                                        || sinks.iter().any(|s| s.name == *parent_name && s.port == *port);
                                    if !parent_already {
                                        let ep = SchematicEndpoint {
                                            endpoint_type: "instance".to_string(),
                                            name: parent_name.clone(),
                                            port: port.clone(),
                                        };
                                        sinks.push(ep);
                                    }
                                }
                            }
                            continue;
                        }
                        if let Some(port) = netlist.ports.get(port_id) {
                            let ep = SchematicEndpoint {
                                endpoint_type: "instance".to_string(),
                                name: inst.name.clone(),
                                port: port.name.clone(),
                            };
                            match port.direction {
                                PortDirection::Output => {
                                    if driver.is_none() { driver = Some(ep); } else { sinks.push(ep); }
                                }
                                _ => { sinks.push(ep); }
                            }
                        }
                    }
                }
            }
        }

        // If no explicit driver found, use first endpoint as driver
        if driver.is_none() && !sinks.is_empty() {
            driver = Some(sinks.remove(0));
        }

        // Skip nets with no connections
        if driver.is_none() || sinks.is_empty() {
            continue;
        }

        nets.push(SchematicNet {
            name: net_name,
            width: 1,
            net_class: net_class_str,
            voltage,
            driver: driver.unwrap(),
            sinks,
        });
    }

    // --- 5b. Align instance connection directions with net roles ---
    // The viewer expects: net driver → _out port, net sink → _in port.
    // We must ensure instance connection directions match their net roles,
    // otherwise edges can't connect and components appear unconnected.
    //
    // A pin can appear in multiple nets with different roles (e.g., tvs.K is
    // a sink of VIN and a driver of filtered_in). In that case, we need both
    // an "in" and "out" connection for the same port.
    let mut pin_roles: HashMap<(String, String), std::collections::HashSet<String>> = HashMap::new();
    for net in &nets {
        if net.driver.endpoint_type == "instance" {
            pin_roles.entry((net.driver.name.clone(), net.driver.port.clone()))
                .or_default()
                .insert("out".to_string());
        }
        for sink in &net.sinks {
            if sink.endpoint_type == "instance" {
                pin_roles.entry((sink.name.clone(), sink.port.clone()))
                    .or_default()
                    .insert("in".to_string());
            }
        }
    }

    // Apply roles: set direction, and duplicate connections for dual-role pins.
    // For expansion series children, respect the declared pin direction (e.g.
    // an inductor's OUT pin stays "out" even if it's a sink on a power net,
    // because the inductor *creates* that power rail).
    for inst in instances.iter_mut() {
        let is_series_expansion = inst.expansion_role.as_deref() == Some("series");
        let mut extra_connections = Vec::new();
        for conn in inst.connections.iter_mut() {
            // If this is a series expansion child and the pin's declared direction
            // is "out", keep it regardless of net role — the component drives
            // into the power net even though a power symbol also claims driver.
            if is_series_expansion && conn.pin_direction.as_deref() == Some("out") {
                conn.direction = "out".to_string();
                continue;
            }
            let key = (inst.name.clone(), conn.port.clone());
            if let Some(roles) = pin_roles.get(&key) {
                if roles.contains("out") && roles.contains("in") {
                    // Dual-role pin: keep this connection as "in", add an "out" copy
                    conn.direction = "in".to_string();
                    extra_connections.push(SchematicConnection {
                        port: conn.port.clone(),
                        signal: conn.signal.clone(),
                        direction: "out".to_string(),
                        pin_type: conn.pin_type.clone(),
                        pin_direction: conn.pin_direction.clone(),
                    });
                } else if roles.contains("out") {
                    conn.direction = "out".to_string();
                } else if roles.contains("in") {
                    conn.direction = "in".to_string();
                }
            }
        }
        inst.connections.extend(extra_connections);
    }

    // --- 5c. Post-filter: remove orphaned power symbols ---
    // A power symbol is orphaned if all its connections go to nets that don't
    // also connect to other non-power-symbol instances.
    let net_name_set: std::collections::HashSet<String> = nets.iter()
        .map(|n| n.name.clone())
        .collect();
    instances.retain(|inst| {
        // Keep all non-power-symbol instances
        if inst.connections.iter().any(|c| c.pin_type != "power" && c.pin_type != "ground") {
            return true;
        }
        // For power symbol instances, keep only if at least one of their signals
        // appears in a routable net (which requires both driver and sinks)
        inst.connections.iter().any(|c| net_name_set.contains(&c.signal))
    });

    // --- 6. Extract power rails ---
    // Collect names of instances that actually appear in the schematic (have connections)
    let instance_names: std::collections::HashSet<String> = instances.iter()
        .map(|i| i.name.clone())
        .collect();

    let mut power_rails = Vec::new();
    for (net_id, net) in netlist.nets.iter() {
        if let NetClass::Power { voltage, .. } = net.net_class {
            let net_name = net_names.get(&net_id).cloned().unwrap_or_default();

            // Find connected instances that are actually in the schematic
            let mut connected = Vec::new();
            for conn in &net.connections {
                let inst_name = match *conn {
                    ConnectionPoint::PinInstance(pi_id) => {
                        netlist.pin_instances.get(pi_id)
                            .and_then(|pi| netlist.instances.get(pi.instance))
                            .map(|inst| inst.name.clone())
                    }
                    ConnectionPoint::InstancePin(inst_id, _) => {
                        netlist.instances.get(inst_id)
                            .map(|inst| inst.name.clone())
                    }
                    ConnectionPoint::InstancePort(inst_id, _) => {
                        netlist.instances.get(inst_id)
                            .map(|inst| inst.name.clone())
                    }
                    _ => None,
                };
                if let Some(name) = inst_name {
                    if !connected.contains(&name) && instance_names.contains(&name) {
                        connected.push(name);
                    }
                }
            }

            // Only include power rails that connect to actual schematic instances
            if !connected.is_empty() {
                // Look up stage chain from analysis result (power domain NetAttribute)
                // Power domains are in the board scope (a definition_scope), not the global scope
                let stages: Vec<String> = analysis
                    .and_then(|a| {
                        // Search global scope first, then all definition scopes
                        let find_stages = |st: &bhdl_analyzer::symbol_table::SymbolTable| -> Option<Vec<String>> {
                            st.get_nets().iter()
                                .find(|(_, sym)| sym.name == net_name)
                                .and_then(|(_, sym)| sym.net_attributes.as_ref())
                                .map(|attr| attr.stage_names())
                                .filter(|v| !v.is_empty())
                        };
                        find_stages(&a.global_scope)
                            .or_else(|| {
                                a.definition_scopes.values()
                                    .find_map(|scope| find_stages(scope))
                            })
                    })
                    .unwrap_or_default();

                power_rails.push(PowerRail {
                    name: net_name,
                    voltage,
                    max_current: 0.0, // TODO: extract from analysis if available
                    connected_instances: connected,
                    stages,
                });
            }
        }
    }

    // --- 7. Extract flow paths and classify placement roles ---
    let flow_paths = extract_flow_paths(analysis);
    classify_placement_roles(&mut instances, &flow_paths, &net_class_map, &net_names);

    Ok(SchematicData {
        entity_name: top_module.name.clone(),
        ports,
        instances,
        nets,
        power_rails,
        flow_paths,
        file_path: None,
        entity_line: None,
        simulation,
    })
}

/// Classify a `NetClass` into a string label and optional voltage.
fn classify_net(net_class: &NetClass) -> (String, Option<f64>) {
    match net_class {
        NetClass::Signal => ("signal".to_string(), None),
        NetClass::Power { voltage: v, .. } => ("power".to_string(), Some(*v)),
        NetClass::Ground => ("ground".to_string(), None),
        NetClass::DifferentialPair { .. } => ("signal".to_string(), None),
        NetClass::Bus { .. } => ("signal".to_string(), None),
    }
}

/// Determine whether a pin should be placed on the WEST (in) or EAST (out) side.
fn determine_pin_direction(
    pin_dir: &PinDirection,
    pin_type: &PinType,
    pin_name: &str,
    net_class: Option<&str>,
) -> &'static str {
    match pin_dir {
        PinDirection::In => "in",
        PinDirection::Out => "out",
        PinDirection::InOut => "in", // default inout to input side
        PinDirection::Power => "in",
        PinDirection::Ground => "in",
        PinDirection::Passive => {
            // Heuristic for passive components:
            // - Pin connected to power → input side (power feeds in from left)
            // - Pin connected to ground → output side (ground sinks to right)
            // - Pin "1" → input, Pin "2" → output (left-to-right flow)
            if matches!(net_class, Some("power")) {
                "in"
            } else if matches!(net_class, Some("ground")) {
                "out" // ground is always a sink → right side
            } else if pin_name == "1" || pin_name == "A" || pin_name == "pos" || pin_name == "IN" {
                "in"
            } else if pin_name == "2" || pin_name == "K" || pin_name == "neg" || pin_name == "OUT" {
                "out"
            } else {
                // Default: use pin_type as a hint
                match pin_type {
                    PinType::Power | PinType::Ground => "in",
                    _ => "in",
                }
            }
        }
    }
}

/// Convert raw PinDirection to a string (preserving the original declaration).
fn raw_pin_dir_str(pin_dir: &PinDirection) -> &'static str {
    match pin_dir {
        PinDirection::In => "in",
        PinDirection::Out => "out",
        PinDirection::InOut => "inout",
        PinDirection::Power => "power",
        PinDirection::Ground => "ground",
        PinDirection::Passive => "passive",
    }
}

/// Convert PinType to a string label for the renderer.
fn pin_type_to_str(pin_type: &PinType) -> &'static str {
    match pin_type {
        PinType::Signal => "signal",
        PinType::Power => "power",
        PinType::Ground => "ground",
        PinType::Clock => "clock",
        PinType::Reset => "reset",
        PinType::AnalogIn => "signal",
        PinType::AnalogOut => "signal",
        PinType::DifferentialPos => "signal",
        PinType::DifferentialNeg => "signal",
        PinType::Passive => "passive",
    }
}

/// Extract flow paths from the AnalysisResult's FlowTracker.
fn extract_flow_paths(
    analysis: Option<&bhdl_analyzer::AnalysisResult>,
) -> Vec<SchematicFlowPath> {
    let tracker = match analysis.and_then(|a| a.flow_tracker.as_ref()) {
        Some(t) => t,
        None => return Vec::new(),
    };

    tracker
        .get_flow_paths()
        .iter()
        .map(|fp| {
            let intent_name = fp.intent.as_ref().map(|ic| ic.name.clone());
            let intent_params = fp
                .intent
                .as_ref()
                .map(|ic| {
                    ic.params
                        .iter()
                        .filter_map(|p| match p {
                            bhdl_common::intent::IntentParam::Named(k, v) => {
                                Some((k.clone(), format!("{}", v)))
                            }
                            bhdl_common::intent::IntentParam::Positional(v) => {
                                Some(("_".to_string(), format!("{}", v)))
                            }
                        })
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();

            SchematicFlowPath {
                id: fp.id,
                nets: fp.nets.clone(),
                components: fp.components.clone(),
                intent_name,
                intent_params,
            }
        })
        .collect()
}

/// Classify placement roles for instances based on intent and heuristics.
///
/// Intent-based mapping (when flow data is available):
///   voltage_regulation, signal_buffering, level_shifting, delay → MainPath
///   input_protection, overvoltage_protection, esd_protection, emi_filtering → Shunt
///   noise_filtering on power net → Decoupling, on signal net → MainPath
///   current_limiting, current_sensing, voltage_monitoring, test_point → Branch
///
/// Heuristic fallback (when no intent data):
///   2-pin with 1 signal + 1 GND → Shunt
///   Capacitor on power rail → Decoupling
///   Category "regulator" → MainPath
///   Category "protection" → Shunt
///   Default → MainPath
fn classify_placement_roles(
    instances: &mut [SchematicInstance],
    flow_paths: &[SchematicFlowPath],
    net_class_map: &HashMap<NetId, String>,
    net_names: &HashMap<NetId, String>,
) {
    // Build reverse map: net name → net class string
    let net_name_to_class: HashMap<&str, &str> = net_names
        .iter()
        .filter_map(|(nid, name)| {
            net_class_map.get(nid).map(|cls| (name.as_str(), cls.as_str()))
        })
        .collect();

    // Collect bank parent names (instances that have bank children)
    let bank_parent_names: HashSet<String> = instances
        .iter()
        .filter_map(|inst| inst.bank_parent.clone())
        .collect();

    // Build component → flow path mapping
    let mut component_flows: HashMap<&str, Vec<&SchematicFlowPath>> = HashMap::new();
    for fp in flow_paths {
        for comp in &fp.components {
            component_flows
                .entry(comp.as_str())
                .or_default()
                .push(fp);
        }
    }

    // Pre-compute category map for adjacency lookups (avoids borrow conflict)
    let category_map: HashMap<String, String> = instances
        .iter()
        .map(|inst| (inst.name.clone(), inst.category.clone()))
        .collect();

    for inst in instances.iter_mut() {
        // Record flow IDs and intent (for annotation/hover, not placement)
        if let Some(fps) = component_flows.get(inst.name.as_str()) {
            inst.flow_ids = fps.iter().map(|f| f.id).collect();
            if let Some(fp) = fps.iter().find(|fp| fp.intent_name.is_some()) {
                inst.intent = fp.intent_name.clone();
            }
        }

        // EXPANSION ROLE OVERRIDE: virtual-pin expanded components get their role
        // from the expander metadata, not from topology or intent heuristics.
        if let Some(role) = inst.expansion_role.as_deref() {
            inst.placement_role = Some(match role {
                "series" => PlacementRole::MainPath,
                // "shunt" and all "output_*" roles (multi-tier ripple caps)
                // are vertical drops to ground
                s if s == "shunt" || s.starts_with("output_") => PlacementRole::Shunt,
                _ => PlacementRole::MainPath,
            });
            continue;
        }

        // BANK OVERRIDE: bank-split children and their parent cap are all
        // placed as shunts so the layout groups them as a tight vertical drop.
        if inst.bank_parent.is_some() || bank_parent_names.contains(&inst.name) {
            inst.placement_role = Some(PlacementRole::Shunt);
            continue;
        }

        // TOPOLOGY FIRST: if the circuit structure clearly indicates a role, use it.
        // A component with exactly 1 non-ground signal pin + ground pins is a shunt
        // or decoupling cap, regardless of what the intent says.
        let topo_role = heuristic_role(inst, &net_name_to_class);
        if matches!(topo_role, PlacementRole::Shunt | PlacementRole::Decoupling { .. }) {
            inst.placement_role = Some(topo_role);
            continue;
        }

        // For multi-signal-pin components, use intent to refine placement
        if let Some(intent) = inst.intent.as_deref() {
            let fps = component_flows.get(inst.name.as_str());
            inst.placement_role = Some(match intent {
                "voltage_regulation" | "signal_buffering" | "level_shifting" | "delay"
                | "pulse_stretch" | "debounce" | "anti_alias" | "fast_response" => {
                    PlacementRole::MainPath
                }
                "input_protection" | "overvoltage_protection" | "esd_protection"
                | "overvoltage_clamp" | "emi_filtering" | "glitch_immunity" => {
                    PlacementRole::Shunt
                }
                "noise_filtering" => {
                    let on_power = inst.connections.iter().any(|c| {
                        net_name_to_class.get(c.signal.as_str()) == Some(&"power")
                    });
                    if on_power {
                        let adjacent = fps
                            .and_then(|fps| fps.iter().find(|fp| fp.intent_name.is_some()))
                            .map(|fp| find_adjacent_ic(&inst.name, fp, &category_map))
                            .unwrap_or_default();
                        PlacementRole::Decoupling {
                            adjacent_to: adjacent,
                        }
                    } else {
                        PlacementRole::MainPath
                    }
                }
                "current_limiting" | "current_sensing" => PlacementRole::MainPath,
                "voltage_monitoring" | "test_point" | "data_logging"
                | "fault_detection" => PlacementRole::Branch,
                _ => PlacementRole::MainPath,
            });
            continue;
        }

        // No intent, topology says MainPath — use it
        inst.placement_role = Some(topo_role);
    }

    // Post-pass: propagate intent and flow_ids from bank parents to children.
    // Bank children are created by capacitor bank splitting and won't appear in
    // any flow path, but they share their parent's functional role.
    let parent_intent: HashMap<String, (Option<String>, Vec<usize>)> = instances
        .iter()
        .filter(|inst| bank_parent_names.contains(&inst.name))
        .map(|inst| (inst.name.clone(), (inst.intent.clone(), inst.flow_ids.clone())))
        .collect();
    for inst in instances.iter_mut() {
        if let Some(ref parent_name) = inst.bank_parent {
            if let Some((ref intent, ref fids)) = parent_intent.get(parent_name.as_str()) {
                if inst.intent.is_none() {
                    inst.intent = intent.clone();
                }
                if inst.flow_ids.is_empty() {
                    inst.flow_ids = fids.clone();
                }
            }
        }
    }
}

/// Heuristic role classification when no intent data is available.
fn heuristic_role(
    inst: &SchematicInstance,
    net_name_to_class: &HashMap<&str, &str>,
) -> PlacementRole {
    let signal_pins: Vec<_> = inst
        .connections
        .iter()
        .filter(|c| {
            net_name_to_class.get(c.signal.as_str()) != Some(&"ground")
                && c.pin_type != "ground"
        })
        .collect();
    let gnd_pins: Vec<_> = inst
        .connections
        .iter()
        .filter(|c| {
            net_name_to_class.get(c.signal.as_str()) == Some(&"ground")
                || c.pin_type == "ground"
        })
        .collect();

    // 2-pin with 1 signal + 1 GND → Shunt
    if signal_pins.len() == 1 && !gnd_pins.is_empty() {
        if inst.category == "protection" {
            return PlacementRole::Shunt;
        }
        // Capacitor with 1 signal + GND → always Decoupling (bypass cap)
        if inst.category == "capacitor" {
            return PlacementRole::Decoupling {
                adjacent_to: String::new(),
            };
        }
        // Other 2-pin shunt (e.g., TVS, zener, diode)
        return PlacementRole::Shunt;
    }

    match inst.category.as_str() {
        "regulator" | "buffer" => PlacementRole::MainPath,
        "protection" => PlacementRole::Shunt,
        _ => PlacementRole::MainPath,
    }
}

/// Find the IC closest to a component in the same flow path.
fn find_adjacent_ic(
    inst_name: &str,
    flow_path: &SchematicFlowPath,
    category_map: &HashMap<String, String>,
) -> String {
    let pos = flow_path
        .components
        .iter()
        .position(|c| c == inst_name);

    if let Some(idx) = pos {
        for offset in [1i32, -1, 2, -2] {
            let neighbor_idx = idx as i32 + offset;
            if neighbor_idx >= 0 && (neighbor_idx as usize) < flow_path.components.len() {
                let neighbor_name = &flow_path.components[neighbor_idx as usize];
                if let Some(cat) = category_map.get(neighbor_name) {
                    if cat == "ic" || cat == "regulator" {
                        return neighbor_name.clone();
                    }
                }
            }
        }
    }

    String::new()
}

/// Categorize a component by its entity type name and attributes.
pub fn categorize_component(entity_type: &str, attrs: &HashMap<String, String>) -> String {
    // Primary: use component_class attribute from entity metadata (flows from stdlib)
    if let Some(class) = attrs.get("component_class") {
        return match class.as_str() {
            "resistor" => "resistor",
            "capacitor" | "capacitor_polarized" => "capacitor",
            "inductor" => "inductor",
            "led" => "diode",
            "diode" => "diode",
            "tvs_diode" => "protection",
            "voltage_regulator" | "linear_regulator" | "switching_regulator" => "regulator",
            "opamp" | "op_amp" | "operational_amplifier" => "opamp",
            "buffer" => "buffer",
            "oscillator" => "oscillator",
            "connector" | "test_point" => "connector",
            "fuse" => "resistor",
            "microcontroller" | "microcontroller_multi_domain" | "logic_gate" => "ic",
            _ => "ic",
        }.to_string();
    }

    // Fallback: name-based heuristics (for entities without component_class)
    let lower = entity_type.to_lowercase();
    if lower.starts_with("res") || lower == "r" {
        "resistor".to_string()
    } else if lower.starts_with("cap") || lower == "c" {
        "capacitor".to_string()
    } else if lower.starts_with("ind") || lower == "l" {
        "inductor".to_string()
    } else if lower.starts_with("led") || lower.starts_with("diode") || lower == "d" {
        "diode".to_string()
    } else if lower.contains("regulator") || lower.contains("7805") || lower.contains("lm78")
        || lower.contains("ldo") || lower.contains("vreg")
    {
        "regulator".to_string()
    } else if lower.starts_with("tvs") {
        "protection".to_string()
    } else if lower.starts_with("buf") || lower.starts_with("buffer") {
        "buffer".to_string()
    } else if lower.starts_with("osc") || lower.starts_with("xtal") || lower.starts_with("crystal") {
        "oscillator".to_string()
    } else if lower.starts_with("conn") || lower.starts_with("header") || lower.starts_with("usb") {
        "connector".to_string()
    } else if lower.starts_with("opamp") || lower.starts_with("op_amp") || lower.starts_with("op-amp") {
        "opamp".to_string()
    } else if attrs.contains_key("value") {
        "passive".to_string()
    } else {
        "ic".to_string()
    }
}

/// Compute the symbol variant for specialized rendering from component_class / entity_type.
///
/// Returns `Some("schottky")`, `Some("zener")`, `Some("led")`, `Some("polarized")`,
/// `Some("ferrite_bead")`, etc. for known variants; `None` for default rendering.
fn compute_symbol_variant(component_class: Option<&str>, entity_type: &str) -> Option<String> {
    let lower_entity = entity_type.to_lowercase();
    match component_class {
        Some("led") => Some("led".to_string()),
        Some("capacitor_polarized") => Some("polarized".to_string()),
        Some("ferrite_bead") => Some("ferrite_bead".to_string()),
        Some(cls) if cls.contains("schottky") || cls.contains("Schottky") => Some("schottky".to_string()),
        Some(cls) if cls.contains("zener") || cls.contains("Zener") => Some("zener".to_string()),
        _ => {
            // Fallback: check entity_type name
            if lower_entity.starts_with("led") {
                Some("led".to_string())
            } else if lower_entity.contains("schottky") {
                Some("schottky".to_string())
            } else if lower_entity.contains("zener") {
                Some("zener".to_string())
            } else {
                None
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bhdl_netlist::*;

    /// Build a minimal test netlist: a board with two resistors in series.
    fn make_test_netlist() -> Netlist {
        let mut nl = Netlist::new();

        // Top-level board
        let board_id = nl.add_module("TestBoard".into(), ModuleKind::Board);
        nl.top_level_module = Some(board_id);

        // Add a board input port
        let in_port = nl.add_port(board_id, "VIN".into(), PortDirection::Input, None).unwrap();

        // Add a board output port
        let out_port = nl.add_port(board_id, "VOUT".into(), PortDirection::Output, None).unwrap();

        // Resistor component definition
        let res_def = nl.add_module("Res".into(), ModuleKind::PhysicalComponent);
        let res_pin1 = nl.add_pin(res_def, "1".into(), PinDirection::Passive, PinType::Passive).unwrap();
        let res_pin2 = nl.add_pin(res_def, "2".into(), PinDirection::Passive, PinType::Passive).unwrap();

        // Instance R1
        let r1_id = nl.add_instance("R1".into(), res_def).unwrap();
        {
            let r1 = nl.instances.get_mut(r1_id).unwrap();
            r1.attributes.insert("value".into(), "10k".into());
        }
        let r1_pins = nl.create_pin_instances(r1_id).unwrap();

        // Instance R2
        let r2_id = nl.add_instance("R2".into(), res_def).unwrap();
        {
            let r2 = nl.instances.get_mut(r2_id).unwrap();
            r2.attributes.insert("value".into(), "4.7k".into());
        }
        let r2_pins = nl.create_pin_instances(r2_id).unwrap();

        // Register instances with board
        let board = nl.modules.get_mut(board_id).unwrap();
        board.internal_instances.push(r1_id);
        board.internal_instances.push(r2_id);

        // Net: VIN -> R1.1
        let net_vin = nl.add_net(Some("VIN".into()));
        nl.connect(net_vin, ConnectionPoint::ModulePort(in_port)).unwrap();
        nl.connect(net_vin, ConnectionPoint::PinInstance(r1_pins[0])).unwrap();

        // Net: R1.2 -> R2.1
        let net_mid = nl.add_net(Some("mid".into()));
        nl.connect(net_mid, ConnectionPoint::PinInstance(r1_pins[1])).unwrap();
        nl.connect(net_mid, ConnectionPoint::PinInstance(r2_pins[0])).unwrap();

        // Net: R2.2 -> VOUT
        let net_vout = nl.add_net(Some("VOUT".into()));
        nl.connect(net_vout, ConnectionPoint::PinInstance(r2_pins[1])).unwrap();
        nl.connect(net_vout, ConnectionPoint::ModulePort(out_port)).unwrap();

        nl
    }

    #[test]
    fn test_extract_basic() {
        let nl = make_test_netlist();
        let data = extract_schematic_data(&nl, None, None, None).unwrap();

        assert_eq!(data.entity_name, "TestBoard");
        assert_eq!(data.ports.len(), 2);
        assert_eq!(data.instances.len(), 2);

        // Check ports
        let in_port = data.ports.iter().find(|p| p.name == "VIN").unwrap();
        assert_eq!(in_port.direction, "in");
        let out_port = data.ports.iter().find(|p| p.name == "VOUT").unwrap();
        assert_eq!(out_port.direction, "out");

        // Check instances
        let r1 = data.instances.iter().find(|i| i.name == "R1").unwrap();
        assert_eq!(r1.entity_type, "Res");
        assert_eq!(r1.category, "resistor");
        assert_eq!(r1.connections.len(), 2);

        // Check nets — should have 3 nets connecting everything
        assert!(data.nets.len() >= 2, "Expected at least 2 routable nets, got {}", data.nets.len());
    }

    #[test]
    fn test_extract_power_rails() {
        let mut nl = Netlist::new();
        let board_id = nl.add_module("PowerBoard".into(), ModuleKind::Board);
        nl.top_level_module = Some(board_id);

        // Create a power net
        let vcc_net = nl.add_net_with_class(Some("VCC".into()), NetClass::Power { voltage: 5.0, current: None });

        // Resistor connected to VCC
        let res_def = nl.add_module("Res".into(), ModuleKind::PhysicalComponent);
        let _res_pin1 = nl.add_pin(res_def, "1".into(), PinDirection::Passive, PinType::Passive).unwrap();
        let _res_pin2 = nl.add_pin(res_def, "2".into(), PinDirection::Passive, PinType::Passive).unwrap();

        let r1_id = nl.add_instance("R1".into(), res_def).unwrap();
        let r1_pins = nl.create_pin_instances(r1_id).unwrap();

        let board = nl.modules.get_mut(board_id).unwrap();
        board.internal_instances.push(r1_id);

        nl.connect(vcc_net, ConnectionPoint::PinInstance(r1_pins[0])).unwrap();

        let data = extract_schematic_data(&nl, None, None, None).unwrap();
        assert_eq!(data.power_rails.len(), 1);
        assert_eq!(data.power_rails[0].name, "VCC");
        assert_eq!(data.power_rails[0].voltage, 5.0);
        assert!(data.power_rails[0].connected_instances.contains(&"R1".to_string()));
    }

    #[test]
    fn test_categorize_component() {
        let empty = HashMap::new();
        assert_eq!(categorize_component("Res", &empty), "resistor");
        assert_eq!(categorize_component("Cap", &empty), "capacitor");
        assert_eq!(categorize_component("LED", &empty), "diode");
        assert_eq!(categorize_component("LM7805", &empty), "regulator");
        assert_eq!(categorize_component("TVSDiode", &empty), "protection");
        assert_eq!(categorize_component("ATmega328", &empty), "ic");

        let mut with_value = HashMap::new();
        with_value.insert("value".into(), "100".into());
        assert_eq!(categorize_component("Unknown", &with_value), "passive");
    }
}
