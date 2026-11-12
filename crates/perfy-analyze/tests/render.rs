//! RENDER (DEC-172, analytics.md §4): renders on the processor, on the graphics card and with the video encoder are
//! told apart by measured use, a frame-by-frame animation is one session, and modelling in the same program is not
//! a render.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::render::*;
use common::*;
use perfy_analyze::label::{State, Tag};
use perfy_analyze::pipeline::TickLabel;
use perfy_analyze::score::ResourceId;
use perfy_analyze::session::SessionTracker;
use perfy_analyze::workload::Workload;

fn render_seconds(labels: &[TickLabel]) -> Vec<&TickLabel> {
    labels
        .iter()
        .filter(|l| l.workload == Some(Workload::Render))
        .collect()
}

#[test]
fn a_cpu_render_is_render_with_the_cpu_tag_and_one_session_through_its_saves() {
    let trace = cpu_render();
    let (labels, _) = run(&trace);
    let render = render_seconds(&labels);
    assert_eq!(
        render.len(),
        600,
        "every second of the render, its saves included"
    );
    assert!(
        render
            .iter()
            .filter(|l| l.tags.contains(Tag::RenderCpu))
            .count()
            >= 540
    );
    assert!(render.iter().all(|l| !l.tags.contains(Tag::RenderGpu)));
    let limited = render
        .iter()
        .filter(|l| l.state == State::Limited && l.dominant == Some(ResourceId::CPU_ALL))
        .count();
    assert!(limited >= 500, "CPU_ALL limits the render: {limited}");
    let mut tracker = SessionTracker::new();
    let mut sessions: Vec<_> = trace
        .iter()
        .zip(&labels)
        .filter_map(|(i, l)| tracker.observe(i, l))
        .collect();
    sessions.extend(tracker.finish());
    let renders: Vec<_> = sessions
        .iter()
        .filter(|s| s.workload == Workload::Render)
        .collect();
    assert_eq!(renders.len(), 1, "{sessions:?}");
}

#[test]
fn a_gpu_render_and_a_hardware_export_carry_their_own_tags() {
    let (labels, _) = run(&gpu_render());
    let render = render_seconds(&labels);
    assert_eq!(render.len(), 300);
    assert!(
        render
            .iter()
            .all(|l| l.tags.contains(Tag::RenderGpu) && !l.tags.contains(Tag::RenderCpu))
    );
    let (labels, _) = run(&hardware_export());
    let render = render_seconds(&labels);
    assert_eq!(render.len(), 300);
    assert!(
        render
            .iter()
            .all(|l| l.tags.contains(Tag::RenderHwenc) && !l.tags.contains(Tag::RenderGpu))
    );
}

#[test]
fn modelling_in_a_rendering_program_is_not_a_render() {
    let (labels, _) = run(&modelling());
    assert!(render_seconds(&labels).is_empty());
}
