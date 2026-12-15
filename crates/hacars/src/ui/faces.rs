//! The small pictures of those who speak in the story, shown next to what they say.
//! `scripts/make-faces.sh` cuts them out of the large ones.

use bevy::prelude::*;
use bevy_egui::egui::{self, TextureId, Ui, Vec2};
use bevy_egui::{EguiContexts, EguiTextureHandle};

use super::badge::with_smaller_copies;
use crate::mission::data::Speaker;

pub(super) const SIZE: f32 = 48.0;
/// Every speaker has a picture. Kestrel is a company, so it has its emblem.
/// `Unsigned` mustn't look like anybody: who it is comes out later.
pub(super) const FILES: [(Speaker, &str); 7] = [
    (Speaker::Narrator, "images/faces/narrator.jpeg"),
    (Speaker::Kestrel, "images/faces/kestrel.jpeg"),
    (Speaker::John, "images/faces/john.jpeg"),
    (Speaker::Anton, "images/faces/anton.jpeg"),
    (Speaker::Brandt, "images/faces/brandt.jpeg"),
    (Speaker::Hilda, "images/faces/hilda.jpeg"),
    (Speaker::Unsigned, "images/faces/unsigned.jpeg"),
];

/// The pictures that haven't been read yet.
#[derive(Resource)]
pub struct Loading(Vec<(Speaker, Handle<Image>)>);

pub fn load(mut commands: Commands, server: Res<AssetServer>) {
    commands.insert_resource(Loading(FILES.map(|(who, file)| (who, server.load(file))).into()));
}

/// Where egui's memory has the picture of `who`. It's kept there because story lines are
/// drawn from many places, which would all have to pass the pictures on.
fn key(who: Speaker) -> egui::Id {
    egui::Id::new(("face", who.name()))
}

/// Makes each picture ready for egui as soon as it has been read.
pub fn prepare(mut contexts: EguiContexts, mut loading: ResMut<Loading>, mut images: ResMut<Assets<Image>>) {
    if loading.0.is_empty() {
        return;
    }
    let Ok(ctx) = contexts.ctx_mut().cloned() else { return };
    loading.0.retain(|(who, file)| {
        let Some(image) = images.get(file) else { return true };
        let small = with_smaller_copies(image).unwrap_or_else(|| image.clone());
        let texture = contexts.add_image(EguiTextureHandle::Strong(images.add(small)));
        ctx.data_mut(|d| d.insert_temp(key(*who), texture));
        false
    });
}

/// Draws the picture of `who` with `text` to the right of it.
pub(super) fn beside(ui: &mut Ui, who: Speaker, text: impl FnOnce(&mut Ui)) {
    ui.horizontal_top(|ui| {
        // The space is taken even without the picture, so that nothing moves when it comes.
        let (rect, _) = ui.allocate_exact_size(Vec2::splat(SIZE), egui::Sense::hover());
        if let Some(texture) = ui.data(|d| d.get_temp::<TextureId>(key(who))) {
            egui::Image::new((texture, rect.size())).corner_radius(SIZE / 2.0).paint_at(ui, rect);
        }
        ui.vertical(text);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_files_are_there() {
        let assets = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("assets");
        for (who, file) in FILES {
            assert!(assets.join(file).exists(), "{who:?}");
        }
    }
}
