use heatel::{
    DirSource, Vpk,
    keyvalues::{self, Kv},
};

pub struct Install {
    src: DirSource,
    pub pak: Vpk,
}

impl Install {
    pub fn open() -> Self {
        let src =
            DirSource::new(std::env::var_os("DOTA_DIR").expect("point DOTA_DIR at game/dota"));
        let pak = Vpk::open(&src, "pak01_dir.vpk").expect("read the installed directory");
        Self { src, pak }
    }

    pub fn bytes(&self, path: &str) -> Vec<u8> {
        self.pak
            .read_file(&self.src, path)
            .unwrap_or_else(|e| panic!("{path}: {e}"))
    }

    pub fn script(&self, path: &str) -> Kv {
        keyvalues::parse_kv(keyvalues::text(&self.bytes(path)).unwrap()).unwrap()
    }

    pub fn hero(&self, name: &str) -> Kv {
        self.script(&format!("scripts/npc/heroes/npc_dota_hero_{name}.txt"))
    }
}

pub fn hero<'a>(file: &'a Kv, name: &str) -> &'a Kv {
    file.get("DOTAHeroes")
        .unwrap()
        .get(&format!("npc_dota_hero_{name}"))
        .unwrap()
}
