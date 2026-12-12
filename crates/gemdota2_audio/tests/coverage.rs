use heatel::{Budget, DirSource, Resource, Vpk, sound::SoundEventGraph};
use std::collections::BTreeSet;

#[test]
#[ignore = "requires original build 6997 archives"]
fn dota_archive_operator_and_graph_inventory() {
    let src = DirSource::new(std::env::var("DOTA_DIR").unwrap());
    let pak = Vpk::open(&src, "pak01_dir.vpk").unwrap();
    let mut graph = SoundEventGraph::default();
    let mut budget = Budget::new(32 << 20);
    let mut paths: Vec<_> = pak
        .entries()
        .map(|e| e.path())
        .filter(|p| p.ends_with(".vsndstck_c") || p.ends_with(".vmix_c"))
        .collect();
    paths.sort();
    let mut processors = BTreeSet::new();
    let mut unique_commands = BTreeSet::new();
    for path in &paths {
        let bytes = pak.read_file(&src, path).unwrap();
        let resource = Resource::parse(&bytes).unwrap();
        if path.ends_with(".vsndstck_c") {
            graph.read_stacks(&resource, &mut budget).unwrap();
        } else {
            let root = resource.data().unwrap().unwrap();
            let data = root.get("Graphs").unwrap().as_array().unwrap();
            for g in data {
                let classes: Vec<_> = g
                    .get("m_Processors")
                    .unwrap()
                    .as_array()
                    .unwrap()
                    .iter()
                    .filter_map(|p| p.get("_class")?.as_str())
                    .collect();
                let commands: BTreeSet<_> = g
                    .get("m_MixCommands")
                    .unwrap()
                    .as_array()
                    .unwrap()
                    .iter()
                    .filter_map(|p| p.get("command")?.as_str())
                    .collect();
                processors.extend(classes.into_iter().map(str::to_owned));
                unique_commands.extend(commands.into_iter().map(str::to_owned));
            }
        }
    }
    assert_eq!(processors.len(), 5);
    assert!(processors.contains("CVMixSteamAudioHRTFProcessorDesc"));
    assert!(unique_commands.contains("CMD_SUBMIX_GENERATE_SIDECHAIN"));
    let mut kinds = BTreeSet::new();
    let mut slots = 0;
    for name in graph.stack_names() {
        for op in graph.stack_operators(name, &mut budget).unwrap().unwrap() {
            kinds.insert(op.kind);
            slots += 1;
        }
    }
    assert_eq!(
        (paths.len(), graph.stack_names().len(), slots, kinds.len()),
        (8, 75, 947, 58)
    );
}
