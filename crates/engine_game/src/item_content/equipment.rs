use std::path::Path;

use engine_assets::{AssetPath, AssetServer, SkinData};
use engine_gameplay::ItemCatalog;
use engine_scene::{Animator, Equipment, SerializedEntity};

use crate::dialogue_content::{ProjectProblem, error_with_causes, issue};

pub(super) struct EquipmentChecker<'a> {
    root: &'a Path,
    catalog: &'a ItemCatalog,
    slots: &'a [String],
    assets: Option<Result<AssetServer, String>>,
}

impl<'a> EquipmentChecker<'a> {
    pub(super) fn new(root: &'a Path, catalog: &'a ItemCatalog, slots: &'a [String]) -> Self {
        Self {
            root,
            catalog,
            slots,
            assets: None,
        }
    }

    pub(super) fn check_record(
        &mut self,
        file: &Path,
        owner: &str,
        record: &SerializedEntity,
        problems: &mut Vec<ProjectProblem>,
    ) {
        let Some(value) = record.components.get("Equipment") else {
            return;
        };
        let mut report = |description: String| {
            problems.push(issue(file, format!("{owner}: Equipment: {description}")));
        };
        let equipment = match value.clone().into_rust::<Equipment>() {
            Ok(equipment) => equipment,
            Err(error) => {
                report(error.to_string());
                return;
            }
        };
        if let Err(error) = equipment.validate() {
            report(error_with_causes(&error));
            return;
        }
        if let Err(error) = self
            .catalog
            .validate_equipment(&equipment.slots, self.slots)
        {
            report(error_with_causes(&error));
        }
        if equipment.slots.is_empty() {
            return;
        }
        let catalog = self.catalog;
        let skin = match self.skin(record) {
            Ok(skin) => skin,
            Err(error) => {
                report(error);
                return;
            }
        };
        for (slot, item) in &equipment.slots {
            if let Some(equip) = catalog.get(&item.id).and_then(|item| item.equip.as_ref())
                && skin.joint_index(&equip.bone).is_none()
            {
                report(format!(
                    "item {:?} in slot {slot:?}: unknown bone {:?} in the Animator skin",
                    item.id, equip.bone
                ));
            }
        }
    }

    fn skin(&mut self, record: &SerializedEntity) -> Result<&SkinData, String> {
        let animator = record
            .components
            .get("Animator")
            .ok_or("equipped items require an Animator")?
            .clone()
            .into_rust::<Animator>()
            .map_err(|error| format!("invalid Animator: {error}"))?;
        let model = animator
            .model_asset_path()
            .ok_or("equipped items require a skinned model on the Animator")?
            .parse::<AssetPath>()
            .map_err(|error| format!("invalid Animator model path: {error}"))?;
        let assets = self
            .assets
            .get_or_insert_with(|| {
                AssetServer::with_root(self.root).map_err(|error| error_with_causes(&error))
            })
            .as_mut()
            .map_err(|error| error.clone())?;
        let handle = assets
            .load_gltf_model(&model)
            .map_err(|error| format!("Animator model {model}: {}", error_with_causes(&error)))?;
        assets
            .gltf_model(handle)
            .and_then(|model| model.skins().get(animator.skin_index()))
            .ok_or_else(|| {
                format!(
                    "Animator model {model} has no skin {}",
                    animator.skin_index()
                )
            })
    }
}
