use windows::Win32::Graphics::Direct2D::Common::{D2D1_COLOR_F, D2D_POINT_2F, D2D_RECT_F};
use windows::Win32::Graphics::Direct2D::{
    ID2D1DeviceContext, ID2D1SolidColorBrush, ID2D1StrokeStyle, D2D1_ELLIPSE, D2D1_ROUNDED_RECT,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LucideIcon {
    // Primary dynamic island navigation
    Music2,
    Timer,
    Activity,
    Layers,
    LayoutGrid,
    Bell,
    Settings,
    // Productivity Hub tools
    Clipboard,
    FileText,
    Rocket,
    Search,
    CheckSquare,
    Calendar,
    Crop,
    Calculator,
    Globe,
    Languages,
    Pipette,
    BellRing,
    // AI Bridge & Custom Widgets
    Bot,
    Cpu,
    Sparkles,
    Terminal,
    Play,
    // UI utility glyphs
    Pin,
    Plus,
    Trash2,
    Copy,
    ArrowLeft,
    Eye,
    Star,
    List,
    RotateCcw,
}

impl LucideIcon {
    pub fn label(&self) -> &'static str {
        match self {
            Self::Music2 => "Media",
            Self::Timer => "Focus Timer",
            Self::Activity => "System Monitor",
            Self::Layers => "File Shelf",
            Self::LayoutGrid => "Productivity Hub",
            Self::Bell => "Notifications",
            Self::Settings => "Preferences",
            Self::Bot => "AI Agents",
            Self::Cpu => "Compute",
            Self::Sparkles => "AI",
            Self::Terminal => "Terminal",
            Self::Play => "Play",
            Self::Clipboard => "Clipboard",
            Self::FileText => "Quick Notes",
            Self::Rocket => "App Launcher",
            Self::Search => "Universal Search",
            Self::CheckSquare => "Tasks",
            Self::Calendar => "Calendar",
            Self::Crop => "Screenshot",
            Self::Calculator => "Calculator",
            Self::Globe => "World Clock",
            Self::Languages => "Translator",
            Self::Pipette => "Color Picker",
            Self::BellRing => "Notification Center",
            Self::Pin => "Pin",
            Self::Plus => "New",
            Self::Trash2 => "Delete",
            Self::Copy => "Copy",
            Self::ArrowLeft => "Back",
            Self::Eye => "Privacy",
            Self::Star => "Favorite",
            Self::List => "View",
            Self::RotateCcw => "Reset",
        }
    }
}

/// Renders crisp Lucide-compatible 24x24 viewBox SVG outline geometry onto Direct2D
/// with uniform stroke widths, round caps, and optical centering at `(cx, cy)`.
#[allow(clippy::too_many_arguments)]
pub unsafe fn draw_lucide_icon(
    ctx: &ID2D1DeviceContext,
    brush: &ID2D1SolidColorBrush,
    stroke: &ID2D1StrokeStyle,
    icon: LucideIcon,
    cx: f32,
    cy: f32,
    size: f32,
    stroke_w: f32,
    color: D2D1_COLOR_F,
) {
    brush.SetColor(&color);
    let s = size / 24.0;
    let ox = cx - size * 0.5;
    let oy = cy - size * 0.5;
    let pt = |x: f32, y: f32| D2D_POINT_2F {
        x: ox + x * s,
        y: oy + y * s,
    };
    let line = |x0: f32, y0: f32, x1: f32, y1: f32| {
        ctx.DrawLine(pt(x0, y0), pt(x1, y1), brush, stroke_w, stroke);
    };
    let poly = |pts: &[(f32, f32)]| {
        for w in pts.windows(2) {
            ctx.DrawLine(pt(w[0].0, w[0].1), pt(w[1].0, w[1].1), brush, stroke_w, stroke);
        }
    };
    let circle = |x: f32, y: f32, r: f32| {
        ctx.DrawEllipse(
            &D2D1_ELLIPSE {
                point: pt(x, y),
                radiusX: r * s,
                radiusY: r * s,
            },
            brush,
            stroke_w,
            None,
        );
    };
    let rrect = |x: f32, y: f32, w: f32, h: f32, r: f32| {
        ctx.DrawRoundedRectangle(
            &D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F {
                    left: ox + x * s,
                    top: oy + y * s,
                    right: ox + (x + w) * s,
                    bottom: oy + (y + h) * s,
                },
                radiusX: r * s,
                radiusY: r * s,
            },
            brush,
            stroke_w,
            None,
        );
    };

    match icon {
        LucideIcon::Music2 => {
            // Lucide `music-2`: stemmed eighth note + notehead + stem flag
            circle(8.0, 18.0, 3.0);
            line(11.0, 18.0, 11.0, 4.5);
            poly(&[(11.0, 4.5), (18.5, 6.2), (18.5, 9.4), (11.0, 7.7)]);
        }
        LucideIcon::Timer => {
            // Lucide `timer`: top pusher bar, circle, and dial hand
            line(10.0, 2.5, 14.0, 2.5);
            line(12.0, 2.5, 12.0, 5.5);
            circle(12.0, 14.0, 7.5);
            line(12.0, 14.0, 15.2, 10.8);
        }
        LucideIcon::Activity => {
            // Lucide `activity`: EKG waveform
            poly(&[
                (2.5, 12.0),
                (6.2, 12.0),
                (9.0, 4.5),
                (14.5, 19.5),
                (17.8, 12.0),
                (21.5, 12.0),
            ]);
        }
        LucideIcon::Layers => {
            // Lucide `layers`: 3 stacked isometric diamonds/chevrons
            poly(&[(12.0, 2.8), (21.0, 7.5), (12.0, 12.2), (3.0, 7.5), (12.0, 2.8)]);
            poly(&[(3.0, 12.0), (12.0, 16.7), (21.0, 12.0)]);
            poly(&[(3.0, 16.5), (12.0, 21.2), (21.0, 16.5)]);
        }
        LucideIcon::LayoutGrid => {
            // Lucide `layout-grid`: 2x2 rounded tiles
            rrect(3.0, 3.0, 7.2, 7.2, 1.8);
            rrect(13.8, 3.0, 7.2, 7.2, 1.8);
            rrect(3.0, 13.8, 7.2, 7.2, 1.8);
            rrect(13.8, 13.8, 7.2, 7.2, 1.8);
        }
        LucideIcon::Bell | LucideIcon::BellRing => {
            // Lucide `bell`: bell dome, base rim, clapper
            poly(&[
                (6.0, 14.5),
                (6.8, 7.5),
                (12.0, 4.2),
                (17.2, 7.5),
                (18.0, 14.5),
                (20.0, 17.0),
                (4.0, 17.0),
                (6.0, 14.5),
            ]);
            line(12.0, 2.5, 12.0, 4.2);
            poly(&[(10.0, 19.5), (12.0, 21.0), (14.0, 19.5)]);
            if icon == LucideIcon::BellRing {
                poly(&[(3.5, 6.0), (5.0, 4.2)]);
                poly(&[(20.5, 6.0), (19.0, 4.2)]);
            }
        }
        LucideIcon::Settings => {
            // Lucide `settings`: center ring + 8 radial teeth
            circle(12.0, 12.0, 3.2);
            circle(12.0, 12.0, 7.0);
            for i in 0..8 {
                let ang = (i as f32) * std::f32::consts::FRAC_PI_4;
                let (sa, ca) = ang.sin_cos();
                line(
                    12.0 + ca * 7.2,
                    12.0 + sa * 7.2,
                    12.0 + ca * 9.8,
                    12.0 + sa * 9.8,
                );
            }
        }
        LucideIcon::Clipboard => {
            rrect(8.0, 2.5, 8.0, 3.8, 1.2);
            rrect(4.5, 4.5, 15.0, 17.0, 2.2);
            line(8.5, 11.0, 15.5, 11.0);
            line(8.5, 15.0, 13.5, 15.0);
        }
        LucideIcon::FileText => {
            poly(&[(6.0, 2.8), (14.5, 2.8), (18.5, 6.8), (18.5, 21.0), (6.0, 21.0), (6.0, 2.8)]);
            poly(&[(14.2, 2.8), (14.2, 7.0), (18.5, 7.0)]);
            line(9.0, 11.5, 15.5, 11.5);
            line(9.0, 15.5, 15.5, 15.5);
        }
        LucideIcon::Rocket => {
            poly(&[(12.0, 2.5), (17.0, 7.5), (15.5, 15.0), (8.5, 15.0), (7.0, 7.5), (12.0, 2.5)]);
            circle(12.0, 9.5, 1.8);
            poly(&[(8.5, 13.5), (4.5, 16.5), (8.5, 17.5)]);
            poly(&[(15.5, 13.5), (19.5, 16.5), (15.5, 17.5)]);
            line(10.0, 19.0, 14.0, 19.0);
        }
        LucideIcon::Search => {
            circle(10.5, 10.5, 6.5);
            line(15.4, 15.4, 20.5, 20.5);
        }
        LucideIcon::CheckSquare => {
            rrect(3.5, 3.5, 17.0, 17.0, 3.0);
            poly(&[(8.2, 12.2), (11.0, 15.0), (16.2, 9.0)]);
        }
        LucideIcon::Calendar => {
            rrect(3.5, 4.5, 17.0, 16.5, 2.4);
            line(8.0, 2.5, 8.0, 6.2);
            line(16.0, 2.5, 16.0, 6.2);
            line(3.5, 9.5, 20.5, 9.5);
            line(8.5, 14.2, 15.5, 14.2);
        }
        LucideIcon::Crop => {
            poly(&[(6.5, 3.0), (6.5, 17.5), (21.0, 17.5)]);
            poly(&[(3.0, 6.5), (17.5, 6.5), (17.5, 21.0)]);
        }
        LucideIcon::Calculator => {
            rrect(4.5, 2.5, 15.0, 19.0, 2.4);
            rrect(7.5, 5.5, 9.0, 3.5, 0.8);
            line(8.2, 12.5, 10.0, 12.5);
            line(14.0, 12.5, 15.8, 12.5);
            line(8.2, 16.8, 10.0, 16.8);
            line(14.0, 16.8, 15.8, 16.8);
        }
        LucideIcon::Globe => {
            circle(12.0, 12.0, 9.0);
            line(3.2, 12.0, 20.8, 12.0);
            line(12.0, 3.0, 12.0, 21.0);
            ctx.DrawEllipse(
                &D2D1_ELLIPSE {
                    point: pt(12.0, 12.0),
                    radiusX: 4.5 * s,
                    radiusY: 9.0 * s,
                },
                brush,
                stroke_w * 0.9,
                None,
            );
        }
        LucideIcon::Languages => {
            line(4.0, 5.8, 13.5, 5.8);
            line(8.8, 3.5, 8.8, 5.8);
            poly(&[(11.5, 5.8), (8.2, 12.2), (4.5, 15.0)]);
            line(6.2, 9.5, 11.2, 13.5);
            poly(&[(13.0, 20.5), (16.8, 11.5), (20.5, 20.5)]);
            line(14.4, 17.5, 19.1, 17.5);
        }
        LucideIcon::Pipette => {
            poly(&[(14.5, 4.2), (19.8, 9.5)]);
            poly(&[(16.5, 2.8), (21.2, 7.5), (18.2, 10.5), (13.5, 5.8), (16.5, 2.8)]);
            poly(&[(15.0, 7.0), (6.0, 16.0), (4.0, 20.0), (8.0, 18.0), (17.0, 9.0)]);
        }
        LucideIcon::Pin => {
            poly(&[(9.0, 4.0), (15.0, 4.0), (14.0, 10.5), (17.5, 13.5), (6.5, 13.5), (10.0, 10.5), (9.0, 4.0)]);
            line(12.0, 13.5, 12.0, 20.5);
        }
        LucideIcon::Plus => {
            line(12.0, 5.0, 12.0, 19.0);
            line(5.0, 12.0, 19.0, 12.0);
        }
        LucideIcon::Trash2 => {
            line(4.5, 6.5, 19.5, 6.5);
            poly(&[(9.5, 6.5), (9.5, 3.8), (14.5, 3.8), (14.5, 6.5)]);
            rrect(6.5, 6.5, 11.0, 13.5, 1.8);
            line(10.0, 10.2, 10.0, 16.5);
            line(14.0, 10.2, 14.0, 16.5);
        }
        LucideIcon::Copy => {
            rrect(8.5, 8.5, 11.5, 11.5, 2.0);
            poly(&[(5.5, 15.5), (4.0, 15.5), (4.0, 4.5), (15.5, 4.5), (15.5, 6.2)]);
        }
        LucideIcon::ArrowLeft => {
            line(19.0, 12.0, 5.0, 12.0);
            poly(&[(11.5, 5.5), (5.0, 12.0), (11.5, 18.5)]);
        }
        LucideIcon::Eye => {
            poly(&[(3.0, 12.0), (7.5, 6.8), (12.0, 5.5), (16.5, 6.8), (21.0, 12.0), (16.5, 17.2), (12.0, 18.5), (7.5, 17.2), (3.0, 12.0)]);
            circle(12.0, 12.0, 2.8);
        }
        LucideIcon::Star => {
            poly(&[
                (12.0, 3.2),
                (14.6, 8.6),
                (20.5, 9.4),
                (16.2, 13.5),
                (17.2, 19.5),
                (12.0, 16.7),
                (6.8, 19.5),
                (7.8, 13.5),
                (3.5, 9.4),
                (9.4, 8.6),
                (12.0, 3.2),
            ]);
        }
        LucideIcon::List => {
            line(8.5, 6.5, 20.0, 6.5);
            line(8.5, 12.0, 20.0, 12.0);
            line(8.5, 17.5, 20.0, 17.5);
            line(4.0, 6.5, 5.0, 6.5);
            line(4.0, 12.0, 5.0, 12.0);
            line(4.0, 17.5, 5.0, 17.5);
        }
        LucideIcon::RotateCcw => {
            poly(&[(3.5, 4.5), (3.5, 9.5), (8.5, 9.5)]);
            circle(12.0, 12.5, 7.5);
        }
        LucideIcon::Bot => {
            line(12.0, 3.0, 12.0, 6.5);
            circle(12.0, 2.5, 1.0);
            rrect(4.5, 6.5, 15.0, 13.0, 3.0);
            line(2.5, 12.0, 4.5, 12.0);
            line(19.5, 12.0, 21.5, 12.0);
            circle(9.2, 12.5, 1.1);
            circle(14.8, 12.5, 1.1);
            line(9.0, 16.2, 15.0, 16.2);
        }
        LucideIcon::Cpu => {
            rrect(5.5, 5.5, 13.0, 13.0, 2.0);
            rrect(9.0, 9.0, 6.0, 6.0, 1.0);
            line(9.0, 2.5, 9.0, 5.5);
            line(15.0, 2.5, 15.0, 5.5);
            line(9.0, 18.5, 9.0, 21.5);
            line(15.0, 18.5, 15.0, 21.5);
            line(2.5, 9.0, 5.5, 9.0);
            line(2.5, 15.0, 5.5, 15.0);
            line(18.5, 9.0, 21.5, 9.0);
            line(18.5, 15.0, 21.5, 15.0);
        }
        LucideIcon::Sparkles => {
            poly(&[(12.0, 3.0), (14.2, 9.8), (21.0, 12.0), (14.2, 14.2), (12.0, 21.0), (9.8, 14.2), (3.0, 12.0), (9.8, 9.8), (12.0, 3.0)]);
        }
        LucideIcon::Terminal => {
            rrect(3.0, 4.0, 18.0, 16.0, 2.5);
            poly(&[(7.0, 9.5), (10.5, 12.5), (7.0, 15.5)]);
            line(12.5, 15.5, 17.0, 15.5);
        }
        LucideIcon::Play => {
            poly(&[(7.0, 5.0), (19.0, 12.0), (7.0, 19.0), (7.0, 5.0)]);
        }
    }
}

pub fn lucide_from_approved(icon: crate::bridge::widgets::ApprovedIcon) -> LucideIcon {
    use crate::bridge::widgets::ApprovedIcon;
    match icon {
        ApprovedIcon::Activity => LucideIcon::Activity,
        ApprovedIcon::Bell => LucideIcon::Bell,
        ApprovedIcon::Bot => LucideIcon::Bot,
        ApprovedIcon::Calculator => LucideIcon::Calculator,
        ApprovedIcon::Calendar => LucideIcon::Calendar,
        ApprovedIcon::CheckSquare => LucideIcon::CheckSquare,
        ApprovedIcon::Clipboard => LucideIcon::Clipboard,
        ApprovedIcon::Clock => LucideIcon::Globe,
        ApprovedIcon::Cpu => LucideIcon::Cpu,
        ApprovedIcon::FileText => LucideIcon::FileText,
        ApprovedIcon::Globe => LucideIcon::Globe,
        ApprovedIcon::Layers => LucideIcon::Layers,
        ApprovedIcon::LayoutGrid => LucideIcon::LayoutGrid,
        ApprovedIcon::Music => LucideIcon::Music2,
        ApprovedIcon::Pin => LucideIcon::Pin,
        ApprovedIcon::Play => LucideIcon::Play,
        ApprovedIcon::Rocket => LucideIcon::Rocket,
        ApprovedIcon::Search => LucideIcon::Search,
        ApprovedIcon::Settings => LucideIcon::Settings,
        ApprovedIcon::Sparkles => LucideIcon::Sparkles,
        ApprovedIcon::Star => LucideIcon::Star,
        ApprovedIcon::Terminal => LucideIcon::Terminal,
        ApprovedIcon::Timer => LucideIcon::Timer,
    }
}
