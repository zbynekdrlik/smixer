//! The site as the page sees it.

use std::path::Path;

use sx_engine::{InsertSite, PluginSite, Site};
use sx_proto::{Desk, InsertView, SourceView, StripView, SubmasterView};

/// A plug-in's name: that of its file.
pub fn name(plugin: &PluginSite) -> String {
    let stem = plugin.file.file_stem().map(Path::new);
    stem.unwrap_or(&plugin.file).display().to_string()
}

fn insert(insert: &InsertSite) -> InsertView {
    match insert {
        InsertSite::Plugins(chain) => InsertView::Plugins {
            names: chain.plugins.iter().map(name).collect(),
        },
        InsertSite::Gate(gate) => InsertView::Gate {
            keyed: gate.keyed,
            site: Some(*gate),
        },
        InsertSite::Compressor(compressor) if compressor.ratio.is_infinite() => {
            InsertView::BrickWall {
                site: Some(*compressor),
            }
        }
        InsertSite::Compressor(compressor) => InsertView::Compressor {
            site: Some(*compressor),
        },
        InsertSite::Equaliser(equaliser) => InsertView::Equaliser {
            site: Some(equaliser.clone()),
        },
    }
}

fn inserts(inserts: &[InsertSite]) -> Vec<InsertView> {
    inserts.iter().map(insert).collect()
}

pub fn desk(site: &Site) -> Desk {
    let strips = site.strips.iter().map(|strip| {
        let sources = strip.sources.iter().map(|source| SourceView {
            id: source.id.clone(),
            name: source.name.clone(),
            channels: source.channels.clone(),
            trim_db: source.trim_db,
            late_ms: source.late_ms,
            inserts: inserts(&source.inserts),
        });
        StripView {
            id: strip.id.clone(),
            name: strip.name.clone(),
            submaster: strip.submaster.clone(),
            led_by_hall: strip.led_by_hall,
            silent_while: strip.silent_while.clone(),
            inserts: inserts(&strip.inserts),
            sources: sources.collect(),
        }
    });
    let submasters = site.submasters.iter().map(|submaster| SubmasterView {
        id: submaster.id.clone(),
        name: submaster.name.clone(),
        about: submaster.about.clone(),
        key: submaster.key.clone(),
        inserts: inserts(&submaster.inserts),
    });
    Desk {
        rate: site.rate,
        total_ms: site.total_ms,
        submasters: submasters.collect(),
        strips: strips.collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_page_sees_every_part_of_the_site_by_its_name() {
        let text = r#"
            rate = 96000
            total_ms = 500.0
            [[submaster]]
            id = "speech"
            name = "Speech"
            about = "Raw voices."
            [[submaster.insert]]
            kind = "compressor"
            threshold_db = -1.0
            ratio = inf
            attack_ms = 1.0
            release_ms = 50.0
            [[strip]]
            id = "voice"
            name = "Voice"
            submaster = "speech"
            led_by_hall = true
            [[strip.insert]]
            kind = "compressor"
            threshold_db = -20.0
            ratio = 4.0
            attack_ms = 1.0
            release_ms = 50.0
            [[strip.source]]
            id = "cable"
            name = "Cable"
            channels = ["V"]
            late_ms = 7.0
            [[strip.source.insert]]
            kind = "plugins"
            [[strip.source.insert.plugin]]
            file = "in/a folder/Warm.vst3"
        "#;
        let site: Site = toml::from_str(text).unwrap();
        let desk = desk(&site);
        assert_eq!((desk.rate, desk.total_ms), (96_000, 500.0));
        let (strip, submaster) = (&desk.strips[0], &desk.submasters[0]);
        assert_eq!((&*strip.name, &*submaster.name), ("Voice", "Speech"));
        assert_eq!(submaster.about, "Raw voices.");
        assert!(strip.led_by_hall);
        assert!(matches!(strip.inserts[..], [InsertView::Compressor { .. }]));
        assert!(matches!(
            submaster.inserts[..],
            [InsertView::BrickWall { .. }]
        ));
        for (view, site) in [
            (&strip.inserts, &site.strips[0].inserts),
            (&submaster.inserts, &site.submasters[0].inserts),
        ] {
            assert!(view[0].site().is_some() && view[0].site() == site[0].device());
        }
        let source = &strip.sources[0];
        assert_eq!((&*source.name, source.late_ms), ("Cable", 7.0));
        let names = vec!["Warm".to_owned()];
        assert_eq!(source.inserts, [InsertView::Plugins { names }]);
    }
}
