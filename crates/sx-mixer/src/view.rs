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
        InsertSite::Gate(gate) => InsertView::Gate { keyed: gate.keyed },
        InsertSite::Compressor(compressor) if compressor.ratio.is_infinite() => {
            InsertView::BrickWall
        }
        InsertSite::Compressor(_) => InsertView::Compressor,
        InsertSite::Equaliser(_) => InsertView::Equaliser,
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
            inserts: inserts(&strip.inserts),
            sources: sources.collect(),
        }
    });
    let submasters = site.submasters.iter().map(|submaster| SubmasterView {
        id: submaster.id.clone(),
        name: submaster.name.clone(),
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
