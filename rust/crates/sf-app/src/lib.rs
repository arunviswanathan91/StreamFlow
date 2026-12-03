//! StreamFLOW desktop application: testable logic (axes, density rendering, gate drawing, session state)
//! plus the egui front end in `ui`.

pub mod assist;
pub mod axis;
pub mod cli;
pub mod carry;
pub mod comp_auto;
pub mod comp_check;
pub mod comp_wizard;
pub mod qc_clean;
pub mod cross_sample;
pub mod density;
pub mod describe;
pub mod drawing;
pub mod embed;
pub mod figure;
pub mod figure_font;
pub mod plot_figure;
pub mod positivity;
pub mod raster;
pub mod gate_edit;
pub mod gate_quality;
pub mod jobs;
pub mod layout;
pub mod layout_doc;
pub mod layout_render;
pub mod longitudinal;
pub mod map_compare;
pub mod map_split;
pub mod office;
pub mod sample;
pub mod scatter3d;
pub mod session;
pub mod spectral_app;
pub mod stats_table;
pub mod table_export;
pub mod ui;
