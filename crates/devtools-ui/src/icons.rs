//! 矢量图标：直接用画笔绘制，不依赖字体里的字形，因此总能精确居中。
//!
//! 所有图标都在 16×16 的设计网格里以平台无关的 [`Primitive`] 描述，
//! `egui` 端（[`paint`]）与平台原生后端（Windows Direct2D / macOS CoreGraphics）共用同一套几何定义。

use std::f32::consts::{FRAC_PI_2, TAU};

use egui::{Color32, Painter, Pos2, Rect, Shape, Stroke, Vec2};

/// 界面里用到的矢量图标。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Icon {
    Search,
    Gear,
    Shield,
    Info,
    Sun,
    Moon,
    Monitor,
    Pin,
    Plus,
    Back,
    Pause,
    Play,
    Keyboard,
    Star,
    StarFilled,
    Close,
    Check,
    Warning,
    Document,
    Clock,
    Trash,
    Link,
    Image,
    Folder,
    Box,
    Pencil,
    Return,
    Tab,
    List,
    ChevronUp,
    ChevronDown,
    ChevronRight,
    // 截屏标注工具栏（参照 Snipaste 的工具栏）。
    /// 矩形 / 椭圆工具。
    Shapes,
    Rectangle,
    Ellipse,
    Arrow,
    Marker,
    Mosaic,
    Blur,
    Number,
    /// 一键自动打码敏感信息。
    Redact,
    Text,
    Eraser,
    Undo,
    Redo,
    Save,
    Copy,
    /// 长截图（滚动截图）。
    ScrollCapture,
    /// 提取文字（OCR）。
    Ocr,
    /// 放大。
    ZoomIn,
    /// 缩小。
    ZoomOut,
    /// 排序（三条由长到短的横线）。
    Sort,
}

/// 16×16 设计网格上的平台无关矢量图元。
#[derive(Clone, Debug, PartialEq)]
pub enum Primitive {
    /// 折线（描边）。
    Line {
        points: Vec<[f32; 2]>,
        stroke: f32,
        alpha: f32,
    },
    /// 闭合折线（描边）。
    ClosedLine {
        points: Vec<[f32; 2]>,
        stroke: f32,
        alpha: f32,
    },
    /// 填充凸多边形。
    FillPolygon { points: Vec<[f32; 2]>, alpha: f32 },
    /// 描边圆角矩形（`[x0, y0, x1, y1]`）。
    RectStroke {
        rect: [f32; 4],
        radius: f32,
        stroke: f32,
        alpha: f32,
    },
    /// 填充圆角矩形（`[x0, y0, x1, y1]`）。
    RectFill {
        rect: [f32; 4],
        radius: f32,
        alpha: f32,
    },
    /// 描边圆。
    CircleStroke {
        center: [f32; 2],
        radius: f32,
        stroke: f32,
        alpha: f32,
    },
    /// 填充圆。
    CircleFill {
        center: [f32; 2],
        radius: f32,
        alpha: f32,
    },
    /// 描边椭圆。
    EllipseStroke {
        center: [f32; 2],
        radius: [f32; 2],
        stroke: f32,
        alpha: f32,
    },
}

const DEFAULT_STROKE: f32 = 1.35;

/// 返回图标在 16×16 设计网格里的全部矢量图元。
pub fn primitives(icon: Icon) -> Vec<Primitive> {
    let mut out = Vec::new();
    let line = |out: &mut Vec<Primitive>, pts: &[(f32, f32)]| {
        out.push(Primitive::Line {
            points: pts.iter().map(|&(x, y)| [x, y]).collect(),
            stroke: DEFAULT_STROKE,
            alpha: 1.0,
        });
    };
    let closed = |out: &mut Vec<Primitive>, pts: &[(f32, f32)], fill: bool| {
        let points: Vec<[f32; 2]> = pts.iter().map(|&(x, y)| [x, y]).collect();
        if fill {
            out.push(Primitive::FillPolygon { points, alpha: 1.0 });
        } else {
            out.push(Primitive::ClosedLine {
                points,
                stroke: DEFAULT_STROKE,
                alpha: 1.0,
            });
        }
    };

    match icon {
        Icon::Search => {
            out.push(Primitive::CircleStroke {
                center: [7.0, 7.0],
                radius: 4.6,
                stroke: DEFAULT_STROKE,
                alpha: 1.0,
            });
            line(&mut out, &[(10.4, 10.4), (13.6, 13.6)]);
        }
        Icon::Gear => {
            let teeth = 8;
            let mut points = Vec::with_capacity(teeth * 4);
            for i in 0..teeth {
                let a = i as f32 / teeth as f32 * TAU;
                let step = TAU / teeth as f32;
                for (offset, radius) in [(-0.16, 5.0), (-0.09, 6.6), (0.09, 6.6), (0.16, 5.0)] {
                    let angle = a + offset * step * 2.2;
                    let (s, c) = angle.sin_cos();
                    points.push([8.0 + c * radius, 8.0 + s * radius]);
                }
            }
            out.push(Primitive::ClosedLine {
                points,
                stroke: DEFAULT_STROKE,
                alpha: 1.0,
            });
            out.push(Primitive::CircleStroke {
                center: [8.0, 8.0],
                radius: 2.0,
                stroke: DEFAULT_STROKE,
                alpha: 1.0,
            });
        }
        Icon::Pin => {
            let rotate = |x: f32, y: f32| -> (f32, f32) {
                let (s, c) = (std::f32::consts::FRAC_PI_4).sin_cos();
                let (dx, dy) = (x - 8.0, y - 8.0);
                (8.0 + dx * c - dy * s, 8.0 + dx * s + dy * c)
            };
            let shape = |points: &[(f32, f32)]| -> Vec<(f32, f32)> {
                points.iter().map(|&(x, y)| rotate(x, y)).collect()
            };
            closed(
                &mut out,
                &shape(&[(6.0, 1.5), (10.0, 1.5), (9.6, 3.0), (6.4, 3.0)]),
                true,
            );
            closed(
                &mut out,
                &shape(&[(6.6, 3.0), (9.4, 3.0), (10.4, 7.6), (5.6, 7.6)]),
                false,
            );
            line(&mut out, &shape(&[(3.6, 8.2), (12.4, 8.2)]));
            line(&mut out, &shape(&[(8.0, 8.4), (8.0, 14.6)]));
        }
        Icon::Plus => {
            line(&mut out, &[(8.0, 3.0), (8.0, 13.0)]);
            line(&mut out, &[(3.0, 8.0), (13.0, 8.0)]);
        }
        Icon::Back => line(&mut out, &[(10.0, 3.0), (5.0, 8.0), (10.0, 13.0)]),
        Icon::Pause => {
            out.push(Primitive::RectFill {
                rect: [4.2, 3.0, 6.8, 13.0],
                radius: 1.0,
                alpha: 1.0,
            });
            out.push(Primitive::RectFill {
                rect: [9.2, 3.0, 11.8, 13.0],
                radius: 1.0,
                alpha: 1.0,
            });
        }
        Icon::Play => closed(&mut out, &[(4.8, 2.8), (13.0, 8.0), (4.8, 13.2)], true),
        Icon::Keyboard => {
            out.push(Primitive::RectStroke {
                rect: [1.5, 4.0, 14.5, 12.5],
                radius: 1.6,
                stroke: DEFAULT_STROKE,
                alpha: 1.0,
            });
            for row in [6.4, 8.4] {
                for x in [4.0, 6.4, 8.8, 11.2] {
                    out.push(Primitive::RectFill {
                        rect: [x - 0.6, row - 0.6, x + 0.6, row + 0.6],
                        radius: 0.0,
                        alpha: 1.0,
                    });
                }
            }
            line(&mut out, &[(5.2, 10.5), (10.8, 10.5)]);
        }
        Icon::Star | Icon::StarFilled => {
            let center = [8.0, 8.4];
            let points: Vec<[f32; 2]> = (0..10)
                .map(|i| {
                    let radius = if i % 2 == 0 { 6.8 } else { 2.9 };
                    let angle = -FRAC_PI_2 + i as f32 * TAU / 10.0;
                    let (s, c) = angle.sin_cos();
                    [center[0] + c * radius, center[1] + s * radius]
                })
                .collect();
            if icon == Icon::StarFilled {
                for i in 0..points.len() {
                    let next = points[(i + 1) % points.len()];
                    out.push(Primitive::FillPolygon {
                        points: vec![center, points[i], next],
                        alpha: 1.0,
                    });
                }
            } else {
                out.push(Primitive::ClosedLine {
                    points,
                    stroke: DEFAULT_STROKE,
                    alpha: 1.0,
                });
            }
        }
        Icon::Close => {
            line(&mut out, &[(4.5, 4.5), (11.5, 11.5)]);
            line(&mut out, &[(11.5, 4.5), (4.5, 11.5)]);
        }
        Icon::Check => line(&mut out, &[(3.2, 8.4), (6.6, 11.6), (12.8, 4.6)]),
        Icon::Warning => {
            closed(&mut out, &[(8.0, 2.0), (14.6, 13.6), (1.4, 13.6)], false);
            line(&mut out, &[(8.0, 6.4), (8.0, 9.6)]);
            out.push(Primitive::CircleFill {
                center: [8.0, 11.6],
                radius: 0.85,
                alpha: 1.0,
            });
        }
        Icon::Document => {
            closed(
                &mut out,
                &[
                    (3.6, 1.8),
                    (9.8, 1.8),
                    (12.6, 4.6),
                    (12.6, 14.2),
                    (3.6, 14.2),
                ],
                false,
            );
            line(&mut out, &[(9.8, 1.8), (9.8, 4.6), (12.6, 4.6)]);
            line(&mut out, &[(5.8, 7.6), (10.4, 7.6)]);
            line(&mut out, &[(5.8, 9.9), (10.4, 9.9)]);
            line(&mut out, &[(5.8, 12.0), (8.6, 12.0)]);
        }
        Icon::Clock => {
            out.push(Primitive::CircleStroke {
                center: [8.0, 8.0],
                radius: 6.2,
                stroke: DEFAULT_STROKE,
                alpha: 1.0,
            });
            line(&mut out, &[(8.0, 8.0), (8.0, 4.4)]);
            line(&mut out, &[(8.0, 8.0), (10.8, 9.6)]);
        }
        Icon::Trash => {
            line(&mut out, &[(2.8, 4.6), (13.2, 4.6)]);
            line(&mut out, &[(6.4, 4.4), (6.4, 2.6), (9.6, 2.6), (9.6, 4.4)]);
            closed(
                &mut out,
                &[(4.4, 4.8), (11.6, 4.8), (10.8, 14.0), (5.2, 14.0)],
                false,
            );
        }
        Icon::Link => {
            let mut link = |cx: f32, cy: f32| {
                let points: Vec<(f32, f32)> = (0..24)
                    .map(|i| {
                        let t = i as f32 / 24.0 * TAU;
                        let (s, c) = t.sin_cos();
                        let (x, y) = (c * 3.6, s * 2.1);
                        let (rs, rc) = (-std::f32::consts::FRAC_PI_4).sin_cos();
                        (cx + x * rc - y * rs, cy + x * rs + y * rc)
                    })
                    .collect();
                closed(&mut out, &points, false);
            };
            link(5.9, 10.1);
            link(10.1, 5.9);
        }
        Icon::Image => {
            out.push(Primitive::RectStroke {
                rect: [1.8, 3.0, 14.2, 13.0],
                radius: 1.6,
                stroke: DEFAULT_STROKE,
                alpha: 1.0,
            });
            out.push(Primitive::CircleFill {
                center: [5.4, 6.4],
                radius: 1.25,
                alpha: 1.0,
            });
            line(
                &mut out,
                &[
                    (2.4, 12.0),
                    (6.4, 8.2),
                    (9.0, 10.6),
                    (11.0, 8.6),
                    (13.6, 11.4),
                ],
            );
        }
        Icon::Folder => closed(
            &mut out,
            &[
                (1.8, 3.6),
                (6.2, 3.6),
                (7.8, 5.4),
                (14.2, 5.4),
                (14.2, 13.2),
                (1.8, 13.2),
            ],
            false,
        ),
        Icon::Box => {
            closed(
                &mut out,
                &[(2.4, 5.2), (13.6, 5.2), (13.6, 13.6), (2.4, 13.6)],
                false,
            );
            closed(
                &mut out,
                &[(2.4, 5.2), (4.2, 2.4), (11.8, 2.4), (13.6, 5.2)],
                false,
            );
            line(&mut out, &[(6.4, 8.0), (9.6, 8.0)]);
        }
        Icon::Return => {
            line(&mut out, &[(12.8, 3.4), (12.8, 9.4), (3.6, 9.4)]);
            line(&mut out, &[(6.4, 6.6), (3.6, 9.4), (6.4, 12.2)]);
        }
        Icon::Tab => {
            line(&mut out, &[(2.6, 8.0), (11.6, 8.0)]);
            line(&mut out, &[(8.8, 5.2), (11.6, 8.0), (8.8, 10.8)]);
            line(&mut out, &[(13.4, 4.4), (13.4, 11.6)]);
        }
        Icon::Pencil => {
            closed(
                &mut out,
                &[
                    (10.6, 2.6),
                    (13.4, 5.4),
                    (5.6, 13.2),
                    (2.4, 13.6),
                    (2.8, 10.4),
                ],
                false,
            );
            line(&mut out, &[(9.2, 4.0), (12.0, 6.8)]);
        }
        Icon::List => {
            for y in [4.0, 8.0, 12.0] {
                out.push(Primitive::CircleFill {
                    center: [2.9, y],
                    radius: 1.0,
                    alpha: 1.0,
                });
                line(&mut out, &[(5.8, y), (13.8, y)]);
            }
        }
        Icon::Sun => {
            out.push(Primitive::CircleStroke {
                center: [8.0, 8.0],
                radius: 2.8,
                stroke: DEFAULT_STROKE,
                alpha: 1.0,
            });
            for angle in 0..8 {
                let a = angle as f32 * TAU / 8.0;
                let (s, c) = a.sin_cos();
                line(
                    &mut out,
                    &[
                        (8.0 + c * 4.7, 8.0 + s * 4.7),
                        (8.0 + c * 6.5, 8.0 + s * 6.5),
                    ],
                );
            }
        }
        Icon::Moon => closed(
            &mut out,
            &[
                (10.4, 1.9),
                (10.0, 4.3),
                (10.7, 7.0),
                (12.4, 9.0),
                (14.0, 9.6),
                (12.5, 12.2),
                (9.7, 13.8),
                (6.5, 13.5),
                (3.8, 11.5),
                (2.3, 8.5),
                (2.8, 5.3),
                (5.0, 2.8),
                (7.9, 1.8),
                (10.4, 1.9),
            ],
            false,
        ),
        Icon::Monitor => {
            out.push(Primitive::RectStroke {
                rect: [1.8, 2.8, 14.2, 11.4],
                radius: 1.4,
                stroke: DEFAULT_STROKE,
                alpha: 1.0,
            });
            line(&mut out, &[(8.0, 11.4), (8.0, 14.0)]);
            line(&mut out, &[(5.0, 14.0), (11.0, 14.0)]);
        }
        Icon::Shield => {
            closed(
                &mut out,
                &[
                    (8.0, 1.8),
                    (13.5, 4.0),
                    (13.0, 9.0),
                    (11.0, 12.2),
                    (8.0, 14.2),
                    (5.0, 12.2),
                    (3.0, 9.0),
                    (2.5, 4.0),
                ],
                false,
            );
            line(&mut out, &[(5.5, 8.0), (7.2, 9.7), (10.6, 6.2)]);
        }
        Icon::Info => {
            out.push(Primitive::CircleStroke {
                center: [8.0, 8.0],
                radius: 6.1,
                stroke: DEFAULT_STROKE,
                alpha: 1.0,
            });
            out.push(Primitive::CircleFill {
                center: [8.0, 4.8],
                radius: 0.8,
                alpha: 1.0,
            });
            line(&mut out, &[(8.0, 7.3), (8.0, 11.5)]);
        }
        Icon::ChevronUp => line(&mut out, &[(3.0, 10.5), (8.0, 5.5), (13.0, 10.5)]),
        Icon::ChevronDown => line(&mut out, &[(3.0, 5.5), (8.0, 10.5), (13.0, 5.5)]),
        Icon::ChevronRight => line(&mut out, &[(5.5, 3.0), (10.5, 8.0), (5.5, 13.0)]),
        Icon::Shapes => {
            out.push(Primitive::RectStroke {
                rect: [2.4, 2.8, 10.4, 10.0],
                radius: 1.6,
                stroke: DEFAULT_STROKE,
                alpha: 1.0,
            });
            out.push(Primitive::CircleStroke {
                center: [10.6, 10.6],
                radius: 3.4,
                stroke: DEFAULT_STROKE,
                alpha: 1.0,
            });
        }
        Icon::Rectangle => {
            out.push(Primitive::RectStroke {
                rect: [2.6, 3.6, 13.4, 12.4],
                radius: 1.2,
                stroke: DEFAULT_STROKE,
                alpha: 1.0,
            });
        }
        Icon::Ellipse => {
            out.push(Primitive::EllipseStroke {
                center: [8.0, 8.0],
                radius: [5.6, 4.6],
                stroke: DEFAULT_STROKE,
                alpha: 1.0,
            });
        }
        Icon::Arrow => {
            line(&mut out, &[(3.2, 12.8), (12.2, 3.8)]);
            line(&mut out, &[(6.6, 3.6), (12.4, 3.6), (12.4, 9.4)]);
        }
        Icon::Marker => {
            closed(
                &mut out,
                &[(9.8, 2.2), (13.4, 5.8), (8.2, 11.0), (4.6, 7.4)],
                false,
            );
            closed(
                &mut out,
                &[(4.6, 7.4), (8.2, 11.0), (5.8, 12.6), (3.0, 9.8)],
                true,
            );
            line(&mut out, &[(2.2, 14.2), (13.8, 14.2)]);
        }
        Icon::Mosaic => {
            let cell = 11.0 / 3.0;
            for row in 0..3 {
                for col in 0..3 {
                    if (row + col) % 2 == 0 {
                        let (x, y) = (2.5 + col as f32 * cell, 2.5 + row as f32 * cell);
                        out.push(Primitive::RectFill {
                            rect: [x, y, x + cell, y + cell],
                            radius: 0.0,
                            alpha: 1.0,
                        });
                    }
                }
            }
            out.push(Primitive::RectStroke {
                rect: [2.5, 2.5, 13.5, 13.5],
                radius: 0.0,
                stroke: DEFAULT_STROKE,
                alpha: 1.0,
            });
        }
        Icon::Blur => {
            out.push(Primitive::CircleFill {
                center: [8.0, 8.0],
                radius: 2.0,
                alpha: 1.0,
            });
            out.push(Primitive::CircleStroke {
                center: [8.0, 8.0],
                radius: 4.1,
                stroke: DEFAULT_STROKE,
                alpha: 1.0,
            });
            out.push(Primitive::CircleStroke {
                center: [8.0, 8.0],
                radius: 6.2,
                stroke: 0.9,
                alpha: 0.55,
            });
        }
        Icon::Number => {
            out.push(Primitive::CircleStroke {
                center: [8.0, 8.0],
                radius: 6.0,
                stroke: DEFAULT_STROKE,
                alpha: 1.0,
            });
            line(&mut out, &[(6.5, 6.2), (8.2, 4.9), (8.2, 11.2)]);
            line(&mut out, &[(6.4, 11.2), (10.0, 11.2)]);
        }
        Icon::Redact => {
            let shield = [
                (8.0, 2.2),
                (13.0, 4.0),
                (12.6, 8.6),
                (8.0, 13.8),
                (3.4, 8.6),
                (3.0, 4.0),
            ];
            closed(&mut out, &shield, false);
            line(&mut out, &[(5.4, 8.0), (10.6, 8.0)]);
            line(&mut out, &[(6.2, 5.6), (9.8, 5.6)]);
        }
        Icon::Text => {
            line(&mut out, &[(3.4, 5.0), (3.4, 3.2), (12.6, 3.2), (12.6, 5.0)]);
            line(&mut out, &[(8.0, 3.2), (8.0, 13.0)]);
            line(&mut out, &[(5.8, 13.0), (10.2, 13.0)]);
        }
        Icon::Eraser => {
            closed(
                &mut out,
                &[(9.2, 2.6), (13.6, 7.0), (7.6, 13.0), (3.2, 8.6)],
                false,
            );
            line(&mut out, &[(6.2, 5.6), (10.6, 10.0)]);
            line(&mut out, &[(7.6, 13.0), (13.8, 13.0)]);
        }
        Icon::Undo | Icon::Redo => {
            let mirror = icon == Icon::Redo;
            let x = |x: f32| if mirror { 16.0 - x } else { x };
            let mut points = vec![[x(3.6), 6.0]];
            let center = (9.6, 9.0);
            for i in 0..=12 {
                let angle = -FRAC_PI_2 + i as f32 / 12.0 * std::f32::consts::PI;
                let (sin, cos) = angle.sin_cos();
                points.push([x(center.0 + 3.0 * cos), center.1 + 3.0 * sin]);
            }
            points.push([x(6.0), 12.0]);
            out.push(Primitive::Line {
                points,
                stroke: DEFAULT_STROKE,
                alpha: 1.0,
            });
            line(&mut out, &[(x(6.0), 3.6), (x(3.6), 6.0), (x(6.0), 8.4)]);
        }
        Icon::Save => {
            closed(
                &mut out,
                &[
                    (2.6, 2.6),
                    (11.0, 2.6),
                    (13.4, 5.0),
                    (13.4, 13.4),
                    (2.6, 13.4),
                ],
                false,
            );
            line(&mut out, &[(5.2, 2.6), (5.2, 6.0), (10.0, 6.0), (10.0, 2.6)]);
            closed(
                &mut out,
                &[(4.6, 13.4), (4.6, 9.2), (11.4, 9.2), (11.4, 13.4)],
                false,
            );
        }
        Icon::ScrollCapture => {
            out.push(Primitive::RectStroke {
                rect: [3.0, 2.6, 13.0, 9.0],
                radius: 1.2,
                stroke: DEFAULT_STROKE,
                alpha: 1.0,
            });
            line(&mut out, &[(8.0, 5.0), (8.0, 13.6)]);
            line(&mut out, &[(5.4, 11.0), (8.0, 13.6), (10.6, 11.0)]);
        }
        Icon::Ocr => {
            for (x, y, dx, dy) in [
                (2.6, 2.6, 1.0, 1.0),
                (13.4, 2.6, -1.0, 1.0),
                (2.6, 13.4, 1.0, -1.0),
                (13.4, 13.4, -1.0, -1.0),
            ] {
                line(&mut out, &[(x, y + 3.0 * dy), (x, y), (x + 3.0 * dx, y)]);
            }
            line(&mut out, &[(5.4, 5.6), (10.6, 5.6)]);
            line(&mut out, &[(8.0, 5.6), (8.0, 10.8)]);
        }
        Icon::ZoomIn | Icon::ZoomOut => {
            out.push(Primitive::CircleStroke {
                center: [7.0, 7.0],
                radius: 4.6,
                stroke: DEFAULT_STROKE,
                alpha: 1.0,
            });
            line(&mut out, &[(10.4, 10.4), (13.6, 13.6)]);
            line(&mut out, &[(4.8, 7.0), (9.2, 7.0)]);
            if icon == Icon::ZoomIn {
                line(&mut out, &[(7.0, 4.8), (7.0, 9.2)]);
            }
        }
        Icon::Sort => {
            for (y, right) in [(4.6, 13.2), (8.0, 10.4), (11.4, 7.6)] {
                line(&mut out, &[(2.8, y), (right, y)]);
            }
        }
        Icon::Copy => {
            out.push(Primitive::RectStroke {
                rect: [2.6, 5.4, 10.6, 13.4],
                radius: 1.4,
                stroke: DEFAULT_STROKE,
                alpha: 1.0,
            });
            line(
                &mut out,
                &[
                    (5.4, 5.4),
                    (5.4, 3.8),
                    (6.2, 2.6),
                    (12.2, 2.6),
                    (13.4, 3.8),
                    (13.4, 9.8),
                    (12.2, 10.6),
                    (10.6, 10.6),
                ],
            );
        }
    }
    out
}

/// 16×16 网格坐标到屏幕坐标的映射。
struct Grid {
    rect: Rect,
    scale: f32,
}

impl Grid {
    /// 取 `rect` 中居中的正方形作为 16 × 16 的网格。
    fn new(rect: Rect) -> Self {
        let side = rect.width().min(rect.height());
        let square = Rect::from_center_size(rect.center(), Vec2::splat(side));
        Self {
            rect: square,
            scale: side / 16.0,
        }
    }

    fn p(&self, x: f32, y: f32) -> Pos2 {
        self.rect.min + Vec2::new(x, y) * self.scale
    }

    fn r(&self, value: f32) -> f32 {
        value * self.scale
    }

    fn rect(&self, [x0, y0, x1, y1]: [f32; 4]) -> Rect {
        Rect::from_min_max(self.p(x0, y0), self.p(x1, y1))
    }
}

/// 在 `rect` 中画图标（按 16 × 16 的网格设计，缩放到 `rect` 的短边）。
pub fn paint(painter: &Painter, rect: Rect, icon: Icon, color: Color32) {
    let g = Grid::new(rect);
    let tint = |alpha: f32| {
        if alpha >= 0.999 {
            color
        } else {
            color.gamma_multiply(alpha)
        }
    };
    let stroke_of = |width: f32, alpha: f32| {
        let min_w = if width < DEFAULT_STROKE { 0.8 } else { 1.0 };
        Stroke::new(g.r(width).max(min_w), tint(alpha))
    };

    for primitive in primitives(icon) {
        match primitive {
            Primitive::Line {
                points,
                stroke,
                alpha,
            } => {
                let pts: Vec<Pos2> = points.into_iter().map(|[x, y]| g.p(x, y)).collect();
                painter.add(Shape::line(pts, stroke_of(stroke, alpha)));
            }
            Primitive::ClosedLine {
                points,
                stroke,
                alpha,
            } => {
                let pts: Vec<Pos2> = points.into_iter().map(|[x, y]| g.p(x, y)).collect();
                painter.add(Shape::closed_line(pts, stroke_of(stroke, alpha)));
            }
            Primitive::FillPolygon { points, alpha } => {
                let pts: Vec<Pos2> = points.into_iter().map(|[x, y]| g.p(x, y)).collect();
                painter.add(Shape::convex_polygon(pts, tint(alpha), Stroke::NONE));
            }
            Primitive::RectStroke {
                rect,
                radius,
                stroke,
                alpha,
            } => {
                painter.rect_stroke(
                    g.rect(rect),
                    g.r(radius),
                    stroke_of(stroke, alpha),
                    egui::StrokeKind::Middle,
                );
            }
            Primitive::RectFill {
                rect,
                radius,
                alpha,
            } => {
                painter.rect_filled(g.rect(rect), g.r(radius), tint(alpha));
            }
            Primitive::CircleStroke {
                center: [cx, cy],
                radius,
                stroke,
                alpha,
            } => {
                painter.circle_stroke(g.p(cx, cy), g.r(radius), stroke_of(stroke, alpha));
            }
            Primitive::CircleFill {
                center: [cx, cy],
                radius,
                alpha,
            } => {
                painter.circle_filled(g.p(cx, cy), g.r(radius), tint(alpha));
            }
            Primitive::EllipseStroke {
                center: [cx, cy],
                radius: [rx, ry],
                stroke,
                alpha,
            } => {
                painter.add(Shape::ellipse_stroke(
                    g.p(cx, cy),
                    Vec2::new(g.r(rx), g.r(ry)),
                    stroke_of(stroke, alpha),
                ));
            }
        }
    }
}

/// 在 `rect` 中央绘制 `size` 大小的图标。
pub fn paint_centered(painter: &Painter, rect: Rect, size: f32, icon: Icon, color: Color32) {
    paint(
        painter,
        Rect::from_center_size(rect.center(), Vec2::splat(size)),
        icon,
        color,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn toolbar_icons_produce_valid_16x16_primitives() {
        let icons = [
            Icon::Shapes,
            Icon::Rectangle,
            Icon::Ellipse,
            Icon::Arrow,
            Icon::Pencil,
            Icon::Marker,
            Icon::Mosaic,
            Icon::Blur,
            Icon::Number,
            Icon::Redact,
            Icon::Text,
            Icon::Eraser,
            Icon::Undo,
            Icon::Redo,
            Icon::ScrollCapture,
            Icon::Ocr,
            Icon::Close,
            Icon::Pin,
            Icon::Save,
            Icon::Copy,
        ];
        for icon in icons {
            let prims = primitives(icon);
            assert!(!prims.is_empty(), "{icon:?} should produce primitives");
        }
    }
}
