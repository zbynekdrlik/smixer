//! A chain computed in step, for renders and tests.

use std::collections::VecDeque;
use std::path::Path;

use astack_core::Insert;
use plughost::{BlockContext, Events};

use crate::chain::{Chain, HostError, Plugin, Sound, whole};
use crate::cover::Cover;
use crate::gather::{Gather, Quantum, Single, is_sound, to_single};
use crate::live::{AHEAD, added};

/// The same chain as a [`LiveChain`](crate::LiveChain), but every quantum waits
/// for the plug-ins: nothing is ever missing, however long they take. It adds
/// the same delay, so a render lines up with a live run. Its quanta begin with
/// the sound, those of a live chain with its turn, which only a plug-in can tell
/// that goes by the blocks it is given. After a plug-in failed it gives the dry sound. Not for the
/// sound thread.
///
/// [`process`](Insert::process) cannot fail. Whoever uses the sound asks
/// [`check`](Self::check) first.
pub struct SteadyChain {
    gather: Gather,
    steps: Steps,
}

struct Steps {
    chain: Chain,
    cover: Cover,
    coming: Single,
    /// The plug-ins' sound for the quanta to be heard after the next one.
    ahead: VecDeque<Single>,
    events: Events,
    produced: Events,
    latency: usize,
    /// What went wrong, after which the plug-ins are not asked again.
    failed: Option<String>,
}

impl SteadyChain {
    /// Starts a process with `plugins` in it, as
    /// [`LiveChain::open`](crate::LiveChain::open) does. They are told that they
    /// play live, since they may sound different in a render.
    ///
    /// # Errors
    ///
    /// As [`Chain::open`](crate::Chain::open).
    pub fn open(
        application: &Path,
        plugins: &[Plugin],
        rate: u32,
        quantum: usize,
    ) -> Result<Self, HostError> {
        let sound = Sound {
            rate,
            block: quantum,
            live: true,
        };
        let chain = Chain::open(application, plugins, sound)?;
        let latency = added(quantum) + chain.latency() as usize;
        let silence = || [vec![0.0; quantum], vec![0.0; quantum]];
        Ok(Self {
            gather: Gather::new(quantum),
            steps: Steps {
                chain,
                cover: Cover::new(latency),
                latency,
                coming: silence(),
                ahead: (0..AHEAD).map(|_| silence()).collect(),
                events: Events::new(),
                produced: Events::for_block(),
                failed: None,
            },
        })
    }

    /// The chain itself, to be asked between two calls of
    /// [`process`](Insert::process).
    pub fn chain(&mut self) -> &mut Chain {
        &mut self.steps.chain
    }

    /// Whether everything heard so far is the plug-ins' sound.
    ///
    /// # Errors
    ///
    /// Fails when a plug-in failed on the way, and when one changed its delay,
    /// which a render does not follow.
    pub fn check(&mut self) -> Result<(), HostError> {
        if let Some(reason) = &self.steps.failed {
            return Err(HostError::Plugin(reason.clone()));
        }
        let changes = self.steps.chain.inner.take_changes()?;
        let changed = |timing: &plughost::PluginTiming| timing.latency_changed;
        if changes.snapshot.iter().flatten().any(changed) {
            return Err(HostError::Plugin(
                "it changed its delay during the render".into(),
            ));
        }
        Ok(())
    }
}

impl Insert for SteadyChain {
    fn latency(&self) -> usize {
        self.steps.latency
    }

    fn process(&mut self, sound: [&mut [f64]; 2], _key: [&[f64]; 2]) {
        let steps = &mut self.steps;
        self.gather
            .run(sound, |coming, heard| steps.next(coming, heard));
    }

    /// As a [`LiveChain`](crate::LiveChain) does it.
    fn restart(&mut self) {
        let empty = self.gather.restart();
        self.steps.cover.restart(empty);
    }
}

impl Steps {
    fn next(&mut self, coming: &Quantum, heard: &mut Quantum) {
        to_single(coming, &mut self.coming);
        // The quantum to be heard next leaves its place to the one computed now.
        let Some(mut played) = self.ahead.pop_front() else {
            return;
        };
        let there = self.failed.is_none().then_some(&played);
        self.cover.play(coming, there, true, self.latency, heard);
        if there.is_some() {
            let [left, right] = &mut played;
            let result = self.chain.inner.process_audio_f32(
                &BlockContext::new(self.coming[0].len()),
                &[&self.coming[0], &self.coming[1]],
                &mut [left, right],
                &[],
                &self.events,
                &mut self.produced,
            );
            self.failed = match result {
                Err(error) => Some(whole(&error)),
                Ok(_) if !is_sound(&played) => Some("a sample that is no number".into()),
                Ok(_) => None,
            };
        }
        self.ahead.push_back(played);
    }
}
