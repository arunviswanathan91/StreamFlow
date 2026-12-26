//! The StreamFLOW icon family: original 20 x 20 line icons (1.5 px stroke) drawn with the painter, so they need no
//! font and follow the theme's colour. GENERATED from rust/tools/icons/icons.svg by rust/tools/icons/gen-icons.mjs; edit the
//! SVG and regenerate rather than editing the tables by hand.

use eframe::egui::{self, Color32, Pos2, Rect, Response, Sense, Shape, Stroke, Ui, Vec2};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Icon {
    Workstation,
    Compensation,
    Statistics,
    Qc,
    DimReduction,
    Clustering,
    Spectral,
    CellCycle,
    Proliferation,
    Apoptosis,
    StatsComparison,
    Kinetic,
    Assays,
    Panel,
    Classifier,
    CrossSample,
    Longitudinal,
    N3dScatter,
    Export,
    Audit,
    Tokens,
    Pointer,
    Polygon,
    Rectangle,
    Ellipse,
    Interval,
    Quadrant,
    Wand,
    Lasso,
    Undo,
    Redo,
    Fit,
    Axes,
    Compare,
    Fmo,
    Options,
    Detach,
    More,
    Groups,
    Markers,
    Keywords,
    ChevronRight,
    ChevronLeft,
    ChevronDown,
    Lock,
    Check,
    Warning,
    Negative,
    Unusable,
    Edited,
    Trash,
    Search,
    Menu,
    Sidebar,
    Copy,
    Close,
    Help,
    Job,
    Workspace,
    Refresh,
    LayoutN1,
    LayoutN2,
    LayoutN4,
    LayoutN6,
    LayoutN9,
    LayoutTabs,
    DockLeft,
    DockRight,
    DockBottom,
    Focus,
    Restore,
    Maximize,
    Sun,
    Moon,
    Open,
    Save,
    Plus,
    Grip,
    GateRoot,
    Page,
    Plugin,
    Log,
}

enum P {
    /// Points on the 20 x 20 grid, closed, dashed.
    Line(&'static [(f32, f32)], bool, bool),
    /// x, y, w, h, corner radius, dashed, filled.
    Rect(f32, f32, f32, f32, f32, bool, bool),
    /// cx, cy, r, filled.
    Circle(f32, f32, f32, bool),
}

fn shapes(i: Icon) -> &'static [P] {
    match i {
        Icon::Workstation => &[P::Rect(7.5, 2.5, 5.0, 4.0, 1.0, false, false), P::Rect(2.5, 13.5, 5.0, 4.0, 1.0, false, false), P::Rect(12.5, 13.5, 5.0, 4.0, 1.0, false, false), P::Line(&[(10.0, 6.5), (10.0, 10.0)], false, false), P::Line(&[(5.0, 13.5), (5.0, 10.0), (15.0, 10.0), (15.0, 13.5)], false, false)],
        Icon::Compensation => &[P::Rect(2.5, 2.5, 15.0, 15.0, 1.5, false, false), P::Line(&[(7.5, 2.5), (7.5, 17.5)], false, false), P::Line(&[(12.5, 2.5), (12.5, 17.5)], false, false), P::Line(&[(2.5, 7.5), (17.5, 7.5)], false, false), P::Line(&[(2.5, 12.5), (17.5, 12.5)], false, false), P::Rect(4.0, 4.0, 2.0, 2.0, 0.0, false, true), P::Rect(9.0, 9.0, 2.0, 2.0, 0.0, false, true), P::Rect(14.0, 14.0, 2.0, 2.0, 0.0, false, true)],
        Icon::Statistics => &[P::Line(&[(14.5, 4.0), (5.5, 4.0), (10.5, 10.0), (5.5, 16.0), (14.5, 16.0)], false, false)],
        Icon::Qc => &[P::Rect(2.5, 2.5, 15.0, 15.0, 1.5, false, false), P::Line(&[(5.0, 12.5), (8.0, 9.5), (10.5, 11.5), (15.0, 6.5)], false, false)],
        Icon::DimReduction => &[P::Line(&[(3.0, 2.5), (3.0, 17.0), (17.5, 17.0)], false, false), P::Circle(7.5, 12.0, 1.2, true), P::Circle(9.5, 9.5, 1.2, true), P::Circle(7.0, 8.0, 1.2, true), P::Circle(14.0, 6.0, 1.2, true), P::Circle(15.5, 8.5, 1.2, true), P::Circle(13.0, 9.0, 1.2, true)],
        Icon::Clustering => &[P::Circle(6.0, 6.5, 3.5, false), P::Circle(14.5, 7.5, 2.5, false), P::Circle(9.5, 14.5, 3.0, false), P::Circle(6.0, 6.5, 0.9, true), P::Circle(14.5, 7.5, 0.9, true), P::Circle(9.5, 14.5, 0.9, true)],
        Icon::Spectral => &[P::Line(&[(2.5, 17.0), (17.5, 17.0)], false, false), P::Line(&[(2.5, 15.5), (3.06, 15.25), (3.55, 14.56), (3.99, 13.56), (4.4, 12.33), (4.81, 11.0), (5.24, 9.67), (5.7, 8.44), (6.21, 7.44), (6.81, 6.75), (7.5, 6.5), (8.18, 6.67), (8.74, 7.12), (9.2, 7.8), (9.59, 8.61), (9.94, 9.5), (10.27, 10.39), (10.62, 11.2), (11.0, 11.88), (11.46, 12.33), (12.0, 12.5), (12.54, 12.39), (12.98, 12.08), (13.34, 11.64), (13.63, 11.09), (13.88, 10.5), (14.09, 9.91), (14.29, 9.36), (14.5, 8.92), (14.73, 8.61), (15.0, 8.5), (15.29, 8.7), (15.55, 9.23), (15.79, 10.01), (16.02, 10.96), (16.25, 12.0), (16.48, 13.04), (16.71, 13.99), (16.95, 14.77), (17.21, 15.3), (17.5, 15.5)], false, false)],
        Icon::CellCycle => &[P::Line(&[(2.5, 17.0), (17.5, 17.0)], false, false), P::Line(&[(2.5, 16.5), (2.92, 16.16), (3.3, 15.25), (3.63, 13.91), (3.95, 12.28), (4.25, 10.5), (4.55, 8.72), (4.87, 7.09), (5.2, 5.75), (5.58, 4.84), (6.0, 4.5), (6.42, 4.77), (6.8, 5.49), (7.13, 6.55), (7.45, 7.84), (7.75, 9.25), (8.05, 10.66), (8.37, 11.95), (8.7, 13.01), (9.08, 13.73), (9.5, 14.0), (12.0, 14.0), (12.29, 13.86), (12.55, 13.48), (12.79, 12.92), (13.02, 12.24), (13.25, 11.5), (13.48, 10.76), (13.71, 10.08), (13.95, 9.52), (14.21, 9.14), (14.5, 9.0), (14.79, 9.18), (15.05, 9.68), (15.31, 10.4), (15.56, 11.29), (15.81, 12.25), (16.08, 13.21), (16.38, 14.1), (16.71, 14.82), (17.08, 15.32), (17.5, 15.5)], false, false)],
        Icon::Proliferation => &[P::Line(&[(2.5, 17.0), (17.5, 17.0)], false, false), P::Line(&[(2.5, 16.5), (2.72, 16.39), (2.92, 16.08), (3.09, 15.64), (3.25, 15.09), (3.4, 14.5), (3.55, 13.91), (3.71, 13.36), (3.88, 12.92), (4.08, 12.61), (4.3, 12.5), (4.52, 12.61), (4.72, 12.92), (4.89, 13.36), (5.05, 13.91), (5.2, 14.5), (5.35, 15.09), (5.51, 15.64), (5.68, 16.08), (5.88, 16.39), (6.1, 16.5), (6.32, 16.3), (6.52, 15.77), (6.69, 14.99), (6.85, 14.04), (7.0, 13.0), (7.15, 11.96), (7.31, 11.01), (7.48, 10.23), (7.68, 9.7), (7.9, 9.5), (8.12, 9.7), (8.32, 10.23), (8.49, 11.01), (8.65, 11.96), (8.8, 13.0), (8.95, 14.04), (9.11, 14.99), (9.28, 15.77), (9.48, 16.3), (9.7, 16.5), (9.92, 16.22), (10.12, 15.46), (10.29, 14.34), (10.45, 12.98), (10.6, 11.5), (10.75, 10.02), (10.91, 8.66), (11.08, 7.54), (11.28, 6.78), (11.5, 6.5), (11.72, 6.78), (11.92, 7.54), (12.09, 8.66), (12.25, 10.02), (12.4, 11.5), (12.55, 12.98), (12.71, 14.34), (12.88, 15.46), (13.08, 16.22), (13.3, 16.5)], false, false), P::Line(&[(13.3, 16.5), (13.53, 16.16), (13.73, 15.25), (13.91, 13.91), (14.08, 12.28), (14.24, 10.5), (14.39, 8.72), (14.55, 7.09), (14.72, 5.75), (14.9, 4.84), (15.1, 4.5), (15.3, 4.84), (15.48, 5.75), (15.66, 7.09), (15.84, 8.72), (16.04, 10.5), (16.25, 12.28), (16.5, 13.91), (16.78, 15.25), (17.11, 16.16), (17.5, 16.5)], false, false)],
        Icon::Apoptosis => &[P::Rect(2.5, 2.5, 15.0, 15.0, 1.5, false, false), P::Line(&[(8.0, 2.5), (8.0, 17.5)], false, false), P::Line(&[(2.5, 12.0), (17.5, 12.0)], false, false), P::Circle(5.2, 14.8, 1.0, true), P::Circle(12.5, 15.0, 1.0, true), P::Circle(13.0, 7.0, 1.0, true)],
        Icon::StatsComparison => &[P::Rect(3.0, 7.0, 5.0, 6.0, 0.8, false, false), P::Line(&[(5.5, 3.0), (5.5, 7.0)], false, false), P::Line(&[(5.5, 13.0), (5.5, 17.0)], false, false), P::Line(&[(3.0, 10.0), (8.0, 10.0)], false, false), P::Rect(12.0, 5.0, 5.0, 5.0, 0.8, false, false), P::Line(&[(14.5, 2.5), (14.5, 5.0)], false, false), P::Line(&[(14.5, 10.0), (14.5, 14.5)], false, false), P::Line(&[(12.0, 7.5), (17.0, 7.5)], false, false)],
        Icon::Kinetic => &[P::Line(&[(2.5, 2.5), (2.5, 17.5), (17.5, 17.5)], false, false), P::Line(&[(5.0, 13.0), (8.0, 9.0), (11.0, 11.0), (14.0, 6.0), (17.0, 8.0)], false, false)],
        Icon::Panel => &[P::Line(&[(2.0, 15.5), (18.0, 15.5)], false, false), P::Line(&[(2.5, 15.5), (3.6, 12.0), (4.8, 8.9), (6.0, 6.9), (7.0, 6.5), (8.0, 6.9), (9.2, 8.9), (10.4, 12.0), (11.5, 15.5)], false, false), P::Line(&[(8.5, 15.5), (9.6, 11.3), (10.9, 7.7), (12.0, 5.5), (13.0, 5.0), (14.0, 5.6), (15.2, 8.0), (16.3, 11.5), (17.5, 15.5)], false, false)],
        Icon::Assays => &[P::Line(&[(2.5, 2.5), (2.5, 17.5), (17.5, 17.5)], false, false), P::Line(&[(4.5, 14.5), (7.5, 14.0), (9.5, 12.5), (11.0, 10.0), (12.5, 7.5), (14.5, 6.0), (17.5, 5.5)], false, false), P::Line(&[(11.0, 15.5), (11.0, 17.5)], false, false)],
        Icon::Classifier => &[P::Circle(10.0, 4.0, 1.8, false), P::Circle(5.0, 10.5, 1.8, false), P::Circle(15.0, 10.5, 1.8, false), P::Circle(3.5, 16.2, 1.3, false), P::Circle(7.5, 16.2, 1.3, false), P::Line(&[(8.8, 5.4), (6.2, 9.0)], false, false), P::Line(&[(11.2, 5.4), (13.8, 9.0)], false, false), P::Line(&[(4.5, 12.3), (3.9, 14.9)], false, false), P::Line(&[(5.6, 12.3), (6.9, 14.9)], false, false)],
        Icon::CrossSample => &[P::Rect(2.5, 2.5, 6.0, 6.0, 1.0, false, false), P::Rect(11.5, 2.5, 6.0, 6.0, 1.0, false, false), P::Rect(2.5, 11.5, 6.0, 6.0, 1.0, false, false), P::Rect(11.5, 11.5, 6.0, 6.0, 1.0, false, false), P::Line(&[(4.5, 6.5), (6.5, 4.5)], false, false), P::Line(&[(13.5, 6.5), (15.5, 4.5)], false, false), P::Line(&[(4.5, 15.5), (6.5, 13.5)], false, false), P::Line(&[(13.5, 15.5), (15.5, 13.5)], false, false)],
        Icon::Longitudinal => &[P::Line(&[(6.3, 12.7), (8.2, 11.8)], false, false), P::Line(&[(11.7, 9.8), (13.8, 8.2)], false, false), P::Circle(4.5, 13.5, 2.0, false), P::Circle(10.0, 11.0, 2.0, false), P::Circle(15.5, 7.0, 2.0, false), P::Line(&[(2.5, 17.5), (17.5, 17.5)], false, false)],
        Icon::N3dScatter => &[P::Line(&[(8.0, 11.5), (8.0, 2.5)], false, false), P::Line(&[(8.0, 11.5), (17.5, 14.0)], false, false), P::Line(&[(8.0, 11.5), (2.5, 17.5)], false, false), P::Circle(12.0, 7.0, 1.0, true), P::Circle(14.5, 9.0, 1.0, true), P::Circle(11.0, 5.0, 1.0, true)],
        Icon::Export => &[P::Line(&[(3.0, 12.0), (3.0, 16.5), (17.0, 16.5), (17.0, 12.0)], false, false), P::Line(&[(10.0, 13.0), (10.0, 3.0)], false, false), P::Line(&[(6.5, 6.5), (10.0, 3.0), (13.5, 6.5)], false, false)],
        Icon::Audit => &[P::Rect(3.5, 3.5, 13.0, 14.0, 1.5, false, false), P::Line(&[(7.5, 2.5), (12.5, 2.5), (12.5, 5.0), (7.5, 5.0)], true, false), P::Line(&[(6.5, 10.5), (8.5, 12.5), (12.5, 8.0)], false, false)],
        Icon::Tokens => &[P::Rect(2.5, 2.5, 6.5, 6.5, 1.0, false, false), P::Circle(14.2, 5.8, 3.3, false), P::Line(&[(5.8, 11.0), (9.4, 17.5), (2.2, 17.5)], true, false), P::Line(&[(11.0, 11.5), (17.5, 11.5)], false, false), P::Line(&[(11.0, 14.5), (17.5, 14.5)], false, false), P::Line(&[(11.0, 17.5), (15.0, 17.5)], false, false)],
        Icon::Pointer => &[P::Line(&[(4.5, 3.0), (15.5, 9.5), (10.5, 11.0), (8.0, 16.0)], true, false)],
        Icon::Polygon => &[P::Line(&[(6.0, 3.5), (15.0, 5.0), (17.5, 12.0), (11.5, 17.5), (3.5, 14.5), (3.0, 7.5)], true, false)],
        Icon::Rectangle => &[P::Rect(3.0, 5.0, 14.0, 10.0, 1.0, false, false)],
        Icon::Ellipse => &[P::Line(&[(16.8, 6.83), (17.05, 7.82), (16.95, 8.91), (16.5, 10.06), (15.72, 11.21), (14.66, 12.3), (13.37, 13.27), (11.9, 14.08), (10.34, 14.68), (8.76, 15.05), (7.25, 15.16), (5.87, 15.02), (4.7, 14.63), (3.8, 14.0), (3.2, 13.17), (2.95, 12.18), (3.05, 11.09), (3.5, 9.94), (4.28, 8.79), (5.34, 7.7), (6.63, 6.73), (8.1, 5.92), (9.66, 5.32), (11.24, 4.95), (12.75, 4.84), (14.13, 4.98), (15.3, 5.37), (16.2, 6.0)], true, false)],
        Icon::Interval => &[P::Line(&[(3.0, 5.0), (3.0, 15.0)], false, false), P::Line(&[(17.0, 5.0), (17.0, 15.0)], false, false), P::Line(&[(3.0, 10.0), (17.0, 10.0)], false, false)],
        Icon::Quadrant => &[P::Rect(2.5, 2.5, 15.0, 15.0, 1.5, true, false), P::Line(&[(10.0, 2.5), (10.0, 17.5)], false, false), P::Line(&[(2.5, 10.0), (17.5, 10.0)], false, false)],
        Icon::Wand => &[P::Line(&[(3.5, 16.5), (12.5, 7.5)], false, false), P::Line(&[(11.0, 6.0), (14.0, 9.0)], false, false), P::Line(&[(15.0, 2.5), (15.0, 4.5)], false, false), P::Line(&[(15.0, 7.5), (15.0, 9.5)], false, false), P::Line(&[(12.5, 5.0), (11.0, 5.0)], false, false), P::Line(&[(19.0, 5.0), (17.5, 5.0)], false, false), P::Line(&[(17.0, 2.8), (16.1, 3.7)], false, false), P::Line(&[(17.0, 7.2), (16.1, 6.3)], false, false)],
        Icon::Lasso => &[P::Line(&[(5.0, 11.5), (4.17, 10.64), (3.69, 9.6), (3.56, 8.47), (3.81, 7.33), (4.46, 6.25), (5.5, 5.3), (7.18, 4.5), (9.11, 4.08), (11.14, 4.04), (13.09, 4.35), (14.79, 5.01), (16.1, 6.0), (16.7, 7.07), (16.73, 8.21), (16.23, 9.35), (15.24, 10.39), (13.82, 11.23), (12.0, 11.8), (11.0, 11.95), (10.02, 12.01), (9.08, 11.98), (8.18, 11.86), (7.35, 11.67), (6.6, 11.4)], false, false), P::Line(&[(6.6, 11.4), (6.37, 12.3), (6.39, 13.2), (6.39, 14.1), (6.1, 15.0), (5.73, 15.49), (5.27, 15.9), (4.78, 16.24), (4.3, 16.5)], false, false)],
        Icon::Undo => &[P::Line(&[(7.0, 4.5), (3.5, 8.0), (7.0, 11.5)], false, false), P::Line(&[(3.5, 8.0), (12.0, 8.0), (13.39, 8.22), (14.65, 8.86), (15.64, 9.85), (16.28, 11.11), (16.5, 12.5), (16.28, 13.89), (15.64, 15.15), (14.65, 16.14), (13.39, 16.78), (12.0, 17.0), (9.0, 17.0)], false, false)],
        Icon::Redo => &[P::Line(&[(13.0, 4.5), (16.5, 8.0), (13.0, 11.5)], false, false), P::Line(&[(16.5, 8.0), (8.0, 8.0), (6.61, 8.22), (5.35, 8.86), (4.36, 9.85), (3.72, 11.11), (3.5, 12.5), (3.72, 13.89), (4.36, 15.15), (5.35, 16.14), (6.61, 16.78), (8.0, 17.0), (11.0, 17.0)], false, false)],
        Icon::Fit => &[P::Line(&[(3.0, 7.0), (3.0, 3.0), (7.0, 3.0)], false, false), P::Line(&[(13.0, 3.0), (17.0, 3.0), (17.0, 7.0)], false, false), P::Line(&[(17.0, 13.0), (17.0, 17.0), (13.0, 17.0)], false, false), P::Line(&[(7.0, 17.0), (3.0, 17.0), (3.0, 13.0)], false, false), P::Rect(7.0, 7.0, 6.0, 6.0, 0.8, false, false)],
        Icon::Axes => &[P::Line(&[(4.0, 2.5), (4.0, 16.0), (17.5, 16.0)], false, false), P::Line(&[(2.0, 5.0), (4.0, 2.5), (6.0, 5.0)], false, false), P::Line(&[(15.0, 14.0), (17.5, 16.0), (15.0, 18.0)], false, false), P::Line(&[(7.5, 12.5), (10.0, 9.5), (12.0, 11.0), (15.0, 7.0)], false, false)],
        Icon::Compare => &[P::Rect(2.5, 4.0, 6.5, 12.0, 1.0, false, false), P::Rect(11.0, 4.0, 6.5, 12.0, 1.0, false, false), P::Line(&[(4.5, 12.5), (6.0, 9.5), (7.5, 11.0)], false, false), P::Line(&[(13.0, 12.5), (14.5, 8.5), (16.0, 10.5)], false, false)],
        Icon::Fmo => &[P::Line(&[(2.5, 17.0), (17.5, 17.0)], false, false), P::Line(&[(2.5, 16.5), (2.92, 16.22), (3.3, 15.46), (3.65, 14.34), (3.98, 12.98), (4.31, 11.5), (4.66, 10.02), (5.04, 8.66), (5.46, 7.54), (5.94, 6.78), (6.5, 6.5), (7.06, 6.78), (7.54, 7.54), (7.96, 8.66), (8.34, 10.02), (8.69, 11.5), (9.02, 12.98), (9.35, 14.34), (9.7, 15.46), (10.08, 16.22), (10.5, 16.5)], false, false), P::Line(&[(13.5, 2.5), (13.5, 17.0)], false, true)],
        Icon::Options => &[P::Line(&[(3.0, 5.5), (17.0, 5.5)], false, false), P::Line(&[(3.0, 10.0), (17.0, 10.0)], false, false), P::Line(&[(3.0, 14.5), (17.0, 14.5)], false, false), P::Circle(7.0, 5.5, 1.8, false), P::Circle(13.0, 10.0, 1.8, false), P::Circle(8.5, 14.5, 1.8, false)],
        Icon::Detach => &[P::Line(&[(9.0, 4.0), (4.5, 4.0), (4.24, 4.03), (4.0, 4.13), (3.79, 4.29), (3.63, 4.5), (3.53, 4.74), (3.5, 5.0), (3.5, 15.5), (3.53, 15.76), (3.63, 16.0), (3.79, 16.21), (4.0, 16.37), (4.24, 16.47), (4.5, 16.5), (15.0, 16.5), (15.26, 16.47), (15.5, 16.37), (15.71, 16.21), (15.87, 16.0), (15.97, 15.76), (16.0, 15.5), (16.0, 11.0)], false, false), P::Line(&[(12.0, 3.5), (16.5, 3.5), (16.5, 8.0)], false, false), P::Line(&[(16.5, 3.5), (9.5, 10.5)], false, false)],
        Icon::More => &[P::Circle(10.0, 4.5, 1.5, true), P::Circle(10.0, 10.0, 1.5, true), P::Circle(10.0, 15.5, 1.5, true)],
        Icon::Groups => &[P::Rect(2.5, 5.5, 10.0, 11.0, 1.0, false, false), P::Line(&[(5.5, 5.5), (5.5, 3.5), (17.5, 3.5), (17.5, 13.5), (12.5, 13.5)], false, false), P::Line(&[(5.0, 9.5), (10.0, 9.5)], false, false), P::Line(&[(5.0, 12.5), (8.5, 12.5)], false, false)],
        Icon::Markers => &[P::Line(&[(3.0, 3.0), (10.0, 3.0), (17.0, 10.0), (10.0, 17.0), (3.0, 10.0)], true, false), P::Circle(7.0, 7.0, 1.3, false)],
        Icon::Keywords => &[P::Line(&[(5.0, 2.5), (12.0, 2.5), (16.0, 6.5), (16.0, 17.5), (5.0, 17.5)], true, false), P::Line(&[(12.0, 2.5), (12.0, 6.5), (16.0, 6.5)], false, false), P::Line(&[(7.5, 10.5), (13.5, 10.5)], false, false), P::Line(&[(7.5, 13.5), (13.5, 13.5)], false, false)],
        Icon::ChevronRight => &[P::Line(&[(8.0, 5.0), (13.0, 10.0), (8.0, 15.0)], false, false)],
        Icon::ChevronLeft => &[P::Line(&[(12.0, 5.0), (7.0, 10.0), (12.0, 15.0)], false, false)],
        Icon::ChevronDown => &[P::Line(&[(5.0, 8.0), (10.0, 13.0), (15.0, 8.0)], false, false)],
        Icon::Lock => &[P::Rect(4.0, 9.0, 12.0, 8.5, 1.5, false, false), P::Line(&[(6.5, 9.0), (6.5, 6.5), (6.67, 5.42), (7.17, 4.44), (7.94, 3.67), (8.92, 3.17), (10.0, 3.0), (11.08, 3.17), (12.06, 3.67), (12.83, 4.44), (13.33, 5.42), (13.5, 6.5), (13.5, 9.0)], false, false)],
        Icon::Check => &[P::Line(&[(4.0, 10.5), (8.0, 14.5), (16.0, 5.5)], false, false)],
        Icon::Warning => &[P::Line(&[(10.0, 3.0), (17.5, 16.5), (2.5, 16.5)], true, false), P::Line(&[(10.0, 8.0), (10.0, 12.0)], false, false), P::Circle(10.0, 14.3, 0.8, true)],
        Icon::Negative => &[P::Line(&[(10.0, 16.5), (3.0, 4.5), (17.0, 4.5)], true, false)],
        Icon::Unusable => &[P::Circle(10.0, 10.0, 7.0, false), P::Line(&[(5.0, 15.0), (15.0, 5.0)], false, false)],
        Icon::Edited => &[P::Line(&[(3.5, 16.5), (4.5, 12.5), (13.0, 4.0), (16.0, 7.0), (7.5, 15.5)], true, false), P::Line(&[(11.0, 6.0), (14.0, 9.0)], false, false)],
        Icon::Trash => &[P::Line(&[(3.0, 5.5), (17.0, 5.5)], false, false), P::Line(&[(8.0, 5.5), (8.0, 3.5), (12.0, 3.5), (12.0, 5.5)], false, false), P::Line(&[(5.0, 5.5), (6.0, 17.0), (14.0, 17.0), (15.0, 5.5)], false, false), P::Line(&[(8.5, 9.0), (8.5, 14.0)], false, false), P::Line(&[(11.5, 9.0), (11.5, 14.0)], false, false)],
        Icon::Search => &[P::Circle(8.5, 8.5, 5.0, false), P::Line(&[(12.5, 12.5), (17.0, 17.0)], false, false)],
        Icon::Menu => &[P::Line(&[(3.0, 5.5), (17.0, 5.5)], false, false), P::Line(&[(3.0, 10.0), (17.0, 10.0)], false, false), P::Line(&[(3.0, 14.5), (17.0, 14.5)], false, false)],
        Icon::Sidebar => &[P::Rect(2.5, 3.5, 15.0, 13.0, 1.5, false, false), P::Line(&[(7.5, 3.5), (7.5, 16.5)], false, false), P::Line(&[(13.5, 8.0), (11.5, 10.0), (13.5, 12.0)], false, false)],
        Icon::Copy => &[P::Rect(6.5, 6.5, 10.5, 10.5, 1.5, false, false), P::Line(&[(13.5, 6.5), (13.5, 4.0), (13.47, 3.74), (13.37, 3.5), (13.21, 3.29), (13.0, 3.13), (12.76, 3.03), (12.5, 3.0), (4.0, 3.0), (3.74, 3.03), (3.5, 3.13), (3.29, 3.29), (3.13, 3.5), (3.03, 3.74), (3.0, 4.0), (3.0, 12.5), (3.03, 12.76), (3.13, 13.0), (3.29, 13.21), (3.5, 13.37), (3.74, 13.47), (4.0, 13.5), (6.5, 13.5)], false, false)],
        Icon::Close => &[P::Line(&[(5.0, 5.0), (15.0, 15.0)], false, false), P::Line(&[(15.0, 5.0), (5.0, 15.0)], false, false)],
        Icon::Help => &[P::Circle(10.0, 10.0, 7.5, false), P::Line(&[(7.8, 7.8), (7.92, 7.13), (8.22, 6.52), (8.69, 6.03), (9.29, 5.7), (9.95, 5.56), (10.63, 5.61), (11.26, 5.87), (11.79, 6.29), (12.17, 6.85), (12.37, 7.5), (12.38, 8.18), (12.18, 8.84), (11.8, 9.4), (11.53, 9.58), (11.27, 9.75), (11.01, 9.93), (10.78, 10.12), (10.56, 10.33), (10.37, 10.54), (10.22, 10.79), (10.1, 11.06), (10.03, 11.36), (10.0, 11.7)], false, false), P::Circle(10.0, 14.2, 0.8, true)],
        Icon::Job => &[P::Circle(10.0, 10.0, 7.5, false), P::Line(&[(10.0, 5.5), (10.0, 10.0), (13.0, 12.0)], false, false)],
        Icon::Workspace => &[P::Line(&[(2.5, 6.5), (2.53, 6.24), (2.63, 6.0), (2.79, 5.79), (3.0, 5.63), (3.24, 5.53), (3.5, 5.5), (7.5, 5.5), (9.0, 7.5), (16.5, 7.5), (16.76, 7.53), (17.0, 7.63), (17.21, 7.79), (17.37, 8.0), (17.47, 8.24), (17.5, 8.5), (17.5, 15.5), (17.47, 15.76), (17.37, 16.0), (17.21, 16.21), (17.0, 16.37), (16.76, 16.47), (16.5, 16.5), (3.5, 16.5), (3.24, 16.47), (3.0, 16.37), (2.79, 16.21), (2.63, 16.0), (2.53, 15.76), (2.5, 15.5)], true, false)],
        Icon::Refresh => &[P::Line(&[(16.0, 10.0), (15.72, 11.8), (14.91, 13.43), (13.65, 14.75), (12.05, 15.62), (10.27, 15.98), (8.46, 15.78), (6.79, 15.05), (5.42, 13.86), (4.47, 12.3), (4.03, 10.53), (4.14, 8.72), (4.79, 7.02), (5.92, 5.59), (7.43, 4.57), (9.17, 4.04), (10.99, 4.07), (12.72, 4.64), (14.2, 5.7)], false, false), P::Line(&[(16.0, 3.0), (16.0, 7.0), (12.0, 7.0)], false, false)],
        Icon::LayoutN1 => &[P::Rect(3.0, 3.5, 14.0, 13.0, 1.5, false, false)],
        Icon::LayoutN2 => &[P::Rect(3.0, 3.5, 14.0, 13.0, 1.5, false, false), P::Line(&[(10.0, 3.5), (10.0, 16.5)], false, false)],
        Icon::LayoutN4 => &[P::Rect(3.0, 3.5, 14.0, 13.0, 1.5, false, false), P::Line(&[(10.0, 3.5), (10.0, 16.5)], false, false), P::Line(&[(3.0, 10.0), (17.0, 10.0)], false, false)],
        Icon::LayoutN6 => &[P::Rect(3.0, 3.5, 14.0, 13.0, 1.5, false, false), P::Line(&[(7.67, 3.5), (7.67, 16.5)], false, false), P::Line(&[(12.33, 3.5), (12.33, 16.5)], false, false), P::Line(&[(3.0, 10.0), (17.0, 10.0)], false, false)],
        Icon::LayoutN9 => &[P::Rect(3.0, 3.5, 14.0, 13.0, 1.5, false, false), P::Line(&[(7.67, 3.5), (7.67, 16.5)], false, false), P::Line(&[(12.33, 3.5), (12.33, 16.5)], false, false), P::Line(&[(3.0, 7.83), (17.0, 7.83)], false, false), P::Line(&[(3.0, 12.17), (17.0, 12.17)], false, false)],
        Icon::LayoutTabs => &[P::Line(&[(3.0, 6.5), (17.0, 6.5), (17.0, 16.5), (3.0, 16.5)], true, false), P::Line(&[(3.0, 6.5), (3.0, 4.0), (8.0, 4.0), (8.0, 6.5)], false, false), P::Line(&[(8.0, 4.0), (12.5, 4.0), (12.5, 6.5)], false, false)],
        Icon::DockLeft => &[P::Rect(3.0, 3.5, 14.0, 13.0, 1.5, false, false), P::Line(&[(8.0, 3.5), (8.0, 16.5)], false, false), P::Line(&[(4.8, 7.0), (6.2, 7.0)], false, false), P::Line(&[(4.8, 9.5), (6.2, 9.5)], false, false)],
        Icon::DockRight => &[P::Rect(3.0, 3.5, 14.0, 13.0, 1.5, false, false), P::Line(&[(12.0, 3.5), (12.0, 16.5)], false, false), P::Line(&[(13.8, 7.0), (15.2, 7.0)], false, false), P::Line(&[(13.8, 9.5), (15.2, 9.5)], false, false)],
        Icon::DockBottom => &[P::Rect(3.0, 3.5, 14.0, 13.0, 1.5, false, false), P::Line(&[(3.0, 12.0), (17.0, 12.0)], false, false), P::Line(&[(5.5, 14.3), (9.5, 14.3)], false, false)],
        Icon::Focus => &[P::Line(&[(3.0, 7.5), (3.0, 4.0), (6.5, 4.0)], false, false), P::Line(&[(13.5, 4.0), (17.0, 4.0), (17.0, 7.5)], false, false), P::Line(&[(17.0, 12.5), (17.0, 16.0), (13.5, 16.0)], false, false), P::Line(&[(6.5, 16.0), (3.0, 16.0), (3.0, 12.5)], false, false)],
        Icon::Restore => &[P::Line(&[(6.5, 3.0), (6.5, 6.5), (3.0, 6.5)], false, false), P::Line(&[(13.5, 3.0), (13.5, 6.5), (17.0, 6.5)], false, false), P::Line(&[(17.0, 13.5), (13.5, 13.5), (13.5, 17.0)], false, false), P::Line(&[(3.0, 13.5), (6.5, 13.5), (6.5, 17.0)], false, false)],
        Icon::Maximize => &[P::Line(&[(11.5, 3.5), (16.5, 3.5), (16.5, 8.5)], false, false), P::Line(&[(8.5, 16.5), (3.5, 16.5), (3.5, 11.5)], false, false), P::Line(&[(16.5, 3.5), (11.5, 8.5)], false, false), P::Line(&[(3.5, 16.5), (8.5, 11.5)], false, false)],
        Icon::Sun => &[P::Circle(10.0, 10.0, 3.2, false), P::Line(&[(10.0, 2.5), (10.0, 4.3)], false, false), P::Line(&[(10.0, 15.7), (10.0, 17.5)], false, false), P::Line(&[(2.5, 10.0), (4.3, 10.0)], false, false), P::Line(&[(15.7, 10.0), (17.5, 10.0)], false, false), P::Line(&[(4.7, 4.7), (6.0, 6.0)], false, false), P::Line(&[(14.0, 14.0), (15.3, 15.3)], false, false), P::Line(&[(4.7, 15.3), (6.0, 14.0)], false, false), P::Line(&[(14.0, 6.0), (15.3, 4.7)], false, false)],
        Icon::Moon => &[P::Line(&[(15.8, 12.3), (14.05, 12.68), (12.26, 12.55), (10.58, 11.92), (9.15, 10.85), (8.08, 9.42), (7.45, 7.74), (7.32, 5.95), (7.7, 4.2), (6.01, 5.14), (4.69, 6.55), (3.86, 8.29), (3.6, 10.21), (3.92, 12.11), (4.81, 13.82), (6.18, 15.19), (7.89, 16.08), (9.79, 16.4), (11.71, 16.14), (13.45, 15.31), (14.86, 13.99), (15.8, 12.3)], true, false)],
        Icon::Open => &[P::Line(&[(2.5, 15.5), (2.5, 5.0), (2.53, 4.74), (2.63, 4.5), (2.79, 4.29), (3.0, 4.13), (3.24, 4.03), (3.5, 4.0), (7.5, 4.0), (9.1, 5.8), (15.5, 5.8), (15.76, 5.83), (16.0, 5.93), (16.21, 6.09), (16.37, 6.3), (16.47, 6.54), (16.5, 6.8), (16.5, 8.0)], false, false), P::Line(&[(2.5, 15.5), (4.7, 9.3), (4.78, 9.11), (4.91, 8.94), (5.06, 8.79), (5.24, 8.69), (5.44, 8.62), (5.65, 8.6), (17.25, 8.6), (17.47, 8.64), (17.66, 8.74), (17.81, 8.89), (17.91, 9.09), (17.95, 9.3), (17.91, 9.52), (15.8, 15.5)], true, false)],
        Icon::Save => &[P::Line(&[(3.5, 4.5), (3.53, 4.24), (3.63, 4.0), (3.79, 3.79), (4.0, 3.63), (4.24, 3.53), (4.5, 3.5), (13.5, 3.5), (16.5, 6.5), (16.5, 15.5), (16.47, 15.76), (16.37, 16.0), (16.21, 16.21), (16.0, 16.37), (15.76, 16.47), (15.5, 16.5), (4.5, 16.5), (4.24, 16.47), (4.0, 16.37), (3.79, 16.21), (3.63, 16.0), (3.53, 15.76), (3.5, 15.5)], true, false), P::Line(&[(6.5, 3.5), (6.5, 7.5), (12.5, 7.5), (12.5, 3.5)], false, false), P::Line(&[(6.5, 16.5), (6.5, 11.5), (13.5, 11.5), (13.5, 16.5)], false, false)],
        Icon::Plus => &[P::Line(&[(10.0, 4.5), (10.0, 15.5)], false, false), P::Line(&[(4.5, 10.0), (15.5, 10.0)], false, false)],
        Icon::Grip => &[P::Circle(7.5, 6.0, 1.1, true), P::Circle(12.5, 6.0, 1.1, true), P::Circle(7.5, 10.0, 1.1, true), P::Circle(12.5, 10.0, 1.1, true), P::Circle(7.5, 14.0, 1.1, true), P::Circle(12.5, 14.0, 1.1, true)],
        Icon::GateRoot => &[P::Rect(3.5, 3.5, 13.0, 13.0, 1.5, false, false), P::Circle(8.0, 11.0, 0.9, true), P::Circle(11.5, 8.0, 0.9, true), P::Circle(12.0, 12.5, 0.9, true)],
        Icon::Page => &[P::Rect(2.5, 4.0, 15.0, 12.0, 1.5, false, false), P::Rect(5.0, 6.5, 4.0, 3.5, 0.0, false, false), P::Rect(11.0, 6.5, 4.0, 3.5, 0.0, false, false), P::Line(&[(5.0, 13.0), (15.0, 13.0)], false, false)],
        Icon::Plugin => &[P::Line(&[(7.0, 3.0), (7.0, 7.0)], false, false), P::Line(&[(13.0, 3.0), (13.0, 7.0)], false, false), P::Line(&[(5.0, 7.0), (15.0, 7.0), (15.0, 10.0), (14.76, 11.55), (14.05, 12.94), (12.94, 14.05), (11.55, 14.76), (10.0, 15.0), (8.45, 14.76), (7.06, 14.05), (5.95, 12.94), (5.24, 11.55), (5.0, 10.0)], true, false), P::Line(&[(10.0, 15.0), (10.0, 17.5)], false, false)],
        Icon::Log => &[P::Line(&[(7.0, 5.0), (17.0, 5.0)], false, false), P::Line(&[(7.0, 10.0), (17.0, 10.0)], false, false), P::Line(&[(7.0, 15.0), (14.0, 15.0)], false, false), P::Circle(3.8, 5.0, 0.9, true), P::Circle(3.8, 10.0, 0.9, true), P::Circle(3.8, 15.0, 0.9, true)],
    }
}

/// Draw `icon` filling `rect` (square) in `color`.
pub fn paint(p: &egui::Painter, rect: Rect, icon: Icon, color: Color32) {
    let s = rect.width().min(rect.height()) / 20.0;
    let o = rect.center() - Vec2::splat(10.0 * s);
    let at = |x: f32, y: f32| Pos2::new(o.x + x * s, o.y + y * s);
    let stroke = Stroke::new((1.5 * s).max(1.0), color);
    let dashed = |pts: Vec<Pos2>| Shape::dashed_line(&pts, stroke, 2.0 * s, 2.0 * s);
    for prim in shapes(icon) {
        match *prim {
            P::Line(pts, closed, dash) => {
                let mut v: Vec<Pos2> = pts.iter().map(|&(x, y)| at(x, y)).collect();
                if dash {
                    if closed {
                        v.push(v[0]);
                    }
                    p.extend(dashed(v));
                } else if closed {
                    p.add(Shape::closed_line(v, stroke));
                } else {
                    p.add(Shape::line(v, stroke));
                }
            }
            P::Rect(x, y, w, h, r, dash, fill) => {
                let rr = Rect::from_min_size(at(x, y), Vec2::new(w * s, h * s));
                if fill {
                    p.rect_filled(rr, r * s, color);
                } else if dash {
                    let c = [rr.left_top(), rr.right_top(), rr.right_bottom(), rr.left_bottom(), rr.left_top()];
                    p.extend(dashed(c.to_vec()));
                } else {
                    p.rect_stroke(rr, r * s, stroke);
                }
            }
            P::Circle(cx, cy, r, fill) => {
                if fill {
                    p.circle_filled(at(cx, cy), r * s, color);
                } else {
                    p.circle_stroke(at(cx, cy), r * s, stroke);
                }
            }
        }
    }
}

/// An icon-only button of `size` points with a hover fill; `on` draws it as pressed.
pub fn button(ui: &mut Ui, icon: Icon, size: f32, on: bool, tip: &str) -> Response {
    // the hit area is never under 24 points (WCAG 2.5.8); the drawn icon keeps its size
    let (hit, resp) = ui.allocate_exact_size(Vec2::splat(size.max(24.0)), Sense::click());
    let rect = Rect::from_center_size(hit.center(), Vec2::splat(size));
    let enabled = ui.is_enabled();
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, enabled, tip));
    if on {
        ui.painter().rect_filled(rect, 4.0, super::theme::accent_dim());
        ui.painter().rect_stroke(rect, 4.0, Stroke::new(1.0_f32, super::theme::accent()));
    } else if resp.hovered() && enabled {
        ui.painter().rect_filled(rect, 4.0, super::theme::hover());
    }
    let color = if !enabled { super::theme::faint() } else if on || resp.hovered() { super::theme::text() } else { super::theme::muted() };
    paint(ui.painter(), rect.shrink(size * 0.18), icon, color);
    resp.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(super::theme::keys(tip))
}

/// A small close button (tabs, graph headers): it turns red on hover so it is clear what a click will do.
pub fn close_button(ui: &mut Ui, tip: &str) -> Response {
    let (hit, resp) = ui.allocate_exact_size(Vec2::splat(24.0), Sense::click());
    let rect = Rect::from_center_size(hit.center(), Vec2::splat(20.0));
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, tip));
    let hot = resp.hovered();
    if hot {
        let fill = if super::theme::is_dark() { Color32::from_rgb(0x5A, 0x27, 0x30) } else { Color32::from_rgb(0xF6, 0xD6, 0xD9) };
        ui.painter().rect_filled(rect, 4.0, fill);
    }
    let color = if hot { if super::theme::is_dark() { Color32::from_rgb(0xF2, 0x8A, 0x98) } else { Color32::from_rgb(0xB4, 0x23, 0x2F) } } else { super::theme::muted() };
    paint(ui.painter(), rect.shrink(4.0), Icon::Close, color);
    resp.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(tip)
}

/// Every icon (for the icon sheet and tests).
pub const ALL: [Icon; 82] = [Icon::Workstation, Icon::Compensation, Icon::Statistics, Icon::Qc, Icon::DimReduction, Icon::Clustering, Icon::Spectral, Icon::CellCycle, Icon::Proliferation, Icon::Apoptosis, Icon::StatsComparison, Icon::Kinetic, Icon::Assays, Icon::Panel, Icon::Classifier, Icon::CrossSample, Icon::Longitudinal, Icon::N3dScatter, Icon::Export, Icon::Audit, Icon::Tokens, Icon::Pointer, Icon::Polygon, Icon::Rectangle, Icon::Ellipse, Icon::Interval, Icon::Quadrant, Icon::Wand, Icon::Lasso, Icon::Undo, Icon::Redo, Icon::Fit, Icon::Axes, Icon::Compare, Icon::Fmo, Icon::Options, Icon::Detach, Icon::More, Icon::Groups, Icon::Markers, Icon::Keywords, Icon::ChevronRight, Icon::ChevronLeft, Icon::ChevronDown, Icon::Lock, Icon::Check, Icon::Warning, Icon::Negative, Icon::Unusable, Icon::Edited, Icon::Trash, Icon::Search, Icon::Menu, Icon::Sidebar, Icon::Copy, Icon::Close, Icon::Help, Icon::Job, Icon::Workspace, Icon::Refresh, Icon::LayoutN1, Icon::LayoutN2, Icon::LayoutN4, Icon::LayoutN6, Icon::LayoutN9, Icon::LayoutTabs, Icon::DockLeft, Icon::DockRight, Icon::DockBottom, Icon::Focus, Icon::Restore, Icon::Maximize, Icon::Sun, Icon::Moon, Icon::Open, Icon::Save, Icon::Plus, Icon::Grip, Icon::GateRoot, Icon::Page, Icon::Plugin, Icon::Log];
