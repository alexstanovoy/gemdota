use heatel::{DirSource, Model, Resource, Vpk, keyvalues, material::Material, texture::VTex};

pub struct Install {
    source: DirSource,
    pack: Vpk,
}

impl Install {
    pub fn open() -> Self {
        let source =
            DirSource::new(std::env::var_os("DOTA_DIR").expect("set DOTA_DIR to game/dota"));
        let pack = Vpk::open(&source, "pak01_dir.vpk").expect("read pak01");
        Self { source, pack }
    }

    fn read(&self, path: &str) -> Vec<u8> {
        self.pack
            .read_file(&self.source, &format!("{path}_c"))
            .unwrap_or_else(|error| panic!("{path}: {error}"))
    }

    pub fn model_bytes(&self, name: &str) -> Vec<u8> {
        let key = format!("npc_dota_hero_{name}");
        let definition = format!("scripts/npc/heroes/{key}.txt");
        let text = self.pack.read_file(&self.source, &definition).unwrap();
        let kv = keyvalues::parse_ordered(keyvalues::text(&text).unwrap()).unwrap();
        let body = kv.get("DOTAHeroes").unwrap().get(&key).unwrap();
        let path = body.nonempty("Model").unwrap();
        self.read(path)
    }

    pub fn model(&self, name: &str) -> Model {
        let bytes = self.model_bytes(name);
        Model::read(&Resource::parse(&bytes).unwrap()).unwrap()
    }

    pub fn material(&self, path: &str) -> Material {
        let bytes = self.read(path);
        let data = Resource::parse(&bytes).unwrap().data().unwrap().unwrap();
        Material::from_vmat(path, &data).unwrap()
    }

    pub fn texture(&self, path: &str) -> VTex {
        VTex::parse(&self.read(path)).unwrap()
    }
}
