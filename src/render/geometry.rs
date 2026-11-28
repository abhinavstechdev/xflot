use windows::core::Result;
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_BEZIER_SEGMENT, D2D1_FIGURE_BEGIN_FILLED, D2D1_FIGURE_END_CLOSED, D2D1_FILL_MODE_WINDING,
    D2D_POINT_2F, D2D_RECT_F,
};
use windows::Win32::Graphics::Direct2D::{
    ID2D1Factory1, ID2D1Geometry, ID2D1PathGeometry, D2D1_COMBINE_MODE_UNION, D2D1_ROUNDED_RECT,
};

#[derive(Debug, Clone, Copy)]
pub struct CapsuleRect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    pub radius: f32,
}

impl CapsuleRect {
    pub fn to_d2d_rounded(&self) -> D2D1_ROUNDED_RECT {
        let r = self.radius.min(self.w * 0.5).min(self.h * 0.5).max(0.0);
        D2D1_ROUNDED_RECT {
            rect: D2D_RECT_F {
                left: self.x,
                top: self.y,
                right: self.x + self.w,
                bottom: self.y + self.h,
            },
            radiusX: r,
            radiusY: r,
        }
    }

    pub fn contains_padded(&self, px: f32, py: f32, pad: f32) -> bool {
        px >= self.x - pad
            && px <= self.x + self.w + pad
            && py >= self.y - pad
            && py <= self.y + self.h + pad
    }
}

/// Builds a smooth liquid metaball neck connecting `main` (left) and `droplet` (right)
/// when `gap` is within the surface-tension cohesion distance (`<= 42.0` DIPs).
pub fn build_liquid_bridge(
    factory: &ID2D1Factory1,
    main: &CapsuleRect,
    droplet: &CapsuleRect,
) -> Result<Option<ID2D1PathGeometry>> {
    let main_right = main.x + main.w;
    let drop_left = droplet.x;
    let gap = drop_left - main_right;
    const MAX_COHESION_GAP: f32 = 42.0;
    if gap > MAX_COHESION_GAP || droplet.w < 4.0 || droplet.h < 4.0 {
        return Ok(None);
    }

    let t = (1.0 - (gap.max(-10.0) + 10.0) / (MAX_COHESION_GAP + 10.0)).clamp(0.0, 1.0);
    if t <= 0.02 {
        return Ok(None);
    }

    let cy_m = main.y + main.h * 0.5;
    let cy_d = droplet.y + droplet.h * 0.5;
    let min_h = main.h.min(droplet.h);
    let neck_half_attach = (min_h * 0.46 * t.powf(0.75)).max(2.5);
    let neck_half_waist = (min_h * 0.28 * t * t).max(0.6);

    let x0 = (main_right - main.radius * 0.55).max(main.x + main.w * 0.5);
    let x1 = (drop_left + droplet.radius * 0.55).min(droplet.x + droplet.w * 0.5);
    let xm = (x0 + x1) * 0.5;
    let cym = (cy_m + cy_d) * 0.5;

    unsafe {
        let path = factory.CreatePathGeometry()?;
        let sink = path.Open()?;
        sink.SetFillMode(D2D1_FILL_MODE_WINDING);

        sink.BeginFigure(
            D2D_POINT_2F {
                x: x0,
                y: cy_m - neck_half_attach,
            },
            D2D1_FIGURE_BEGIN_FILLED,
        );
        sink.AddBezier(&D2D1_BEZIER_SEGMENT {
            point1: D2D_POINT_2F {
                x: x0 + (xm - x0) * 0.58,
                y: cy_m - neck_half_waist,
            },
            point2: D2D_POINT_2F {
                x: x1 - (x1 - xm) * 0.58,
                y: cym - neck_half_waist,
            },
            point3: D2D_POINT_2F {
                x: x1,
                y: cy_d - neck_half_attach,
            },
        });
        sink.AddLine(D2D_POINT_2F {
            x: x1,
            y: cy_d + neck_half_attach,
        });
        sink.AddBezier(&D2D1_BEZIER_SEGMENT {
            point1: D2D_POINT_2F {
                x: x1 - (x1 - xm) * 0.58,
                y: cym + neck_half_waist,
            },
            point2: D2D_POINT_2F {
                x: x0 + (xm - x0) * 0.58,
                y: cy_m + neck_half_waist,
            },
            point3: D2D_POINT_2F {
                x: x0,
                y: cy_m + neck_half_attach,
            },
        });
        sink.EndFigure(D2D1_FIGURE_END_CLOSED);
        sink.Close()?;
        Ok(Some(path.into()))
    }
}

/// Builds a top-edge liquid droplet meniscus neck during vertical expansion/collapse,
/// giving an organic "hanging water drop pulling from the top bezel" silhouette.
pub fn build_top_meniscus(
    factory: &ID2D1Factory1,
    main: &CapsuleRect,
    strength: f32,
) -> Result<Option<ID2D1PathGeometry>> {
    let s = strength.clamp(0.0, 1.0);
    if s <= 0.04 || main.y <= 1.0 || main.w < 30.0 {
        return Ok(None);
    }

    let cx = main.x + main.w * 0.5;
    let top_half = (main.w * 0.24 * s).clamp(8.0, 44.0);
    let waist_half = (top_half * 0.36 * s).max(2.0);
    let attach_half = (top_half * 1.18).min(main.w * 0.42);
    let y_top = 0.0f32;
    let y_bot = main.y + (main.radius * 0.35).min(10.0);
    let y_mid = (y_top + y_bot) * 0.5;

    unsafe {
        let path = factory.CreatePathGeometry()?;
        let sink = path.Open()?;
        sink.SetFillMode(D2D1_FILL_MODE_WINDING);
        sink.BeginFigure(
            D2D_POINT_2F {
                x: cx - top_half,
                y: y_top,
            },
            D2D1_FIGURE_BEGIN_FILLED,
        );
        sink.AddLine(D2D_POINT_2F {
            x: cx + top_half,
            y: y_top,
        });
        sink.AddBezier(&D2D1_BEZIER_SEGMENT {
            point1: D2D_POINT_2F {
                x: cx + waist_half,
                y: y_mid * 0.75,
            },
            point2: D2D_POINT_2F {
                x: cx + attach_half * 0.85,
                y: y_mid * 1.25,
            },
            point3: D2D_POINT_2F {
                x: cx + attach_half,
                y: y_bot,
            },
        });
        sink.AddLine(D2D_POINT_2F {
            x: cx - attach_half,
            y: y_bot,
        });
        sink.AddBezier(&D2D1_BEZIER_SEGMENT {
            point1: D2D_POINT_2F {
                x: cx - attach_half * 0.85,
                y: y_mid * 1.25,
            },
            point2: D2D_POINT_2F {
                x: cx - waist_half,
                y: y_mid * 0.75,
            },
            point3: D2D_POINT_2F {
                x: cx - top_half,
                y: y_top,
            },
        });
        sink.EndFigure(D2D1_FIGURE_END_CLOSED);
        sink.Close()?;
        Ok(Some(path.into()))
    }
}

/// Builds a sleek top-edge liquid bulge flush against `y = 0.0` for Peek mode.
pub fn build_top_peek_bulge(
    factory: &ID2D1Factory1,
    main: &CapsuleRect,
) -> Result<ID2D1PathGeometry> {
    let x0 = main.x;
    let x1 = main.x + main.w;
    let y0 = 0.0f32;
    let y1 = (main.y + main.h).max(2.0);
    let shoulder = (main.h * 1.15).clamp(4.0, 14.0).min(main.w * 0.22);
    let bot_r = main.h.min(main.w * 0.35);

    unsafe {
        let path = factory.CreatePathGeometry()?;
        let sink = path.Open()?;
        sink.SetFillMode(D2D1_FILL_MODE_WINDING);
        sink.BeginFigure(D2D_POINT_2F { x: x0 - shoulder * 0.55, y: y0 }, D2D1_FIGURE_BEGIN_FILLED);
        sink.AddLine(D2D_POINT_2F { x: x1 + shoulder * 0.55, y: y0 });
        sink.AddBezier(&D2D1_BEZIER_SEGMENT {
            point1: D2D_POINT_2F { x: x1 + shoulder * 0.10, y: y0 },
            point2: D2D_POINT_2F { x: x1, y: y1 },
            point3: D2D_POINT_2F { x: (x1 - bot_r).max(x0 + main.w * 0.5), y: y1 },
        });
        sink.AddLine(D2D_POINT_2F {
            x: (x0 + bot_r).min(x0 + main.w * 0.5),
            y: y1,
        });
        sink.AddBezier(&D2D1_BEZIER_SEGMENT {
            point1: D2D_POINT_2F { x: x0, y: y1 },
            point2: D2D_POINT_2F { x: x0 - shoulder * 0.10, y: y0 },
            point3: D2D_POINT_2F { x: x0 - shoulder * 0.55, y: y0 },
        });
        sink.EndFigure(D2D1_FIGURE_END_CLOSED);
        sink.Close()?;
        Ok(path.into())
    }
}

/// Unions main capsule, optional side droplet + metaball bridge, and optional top meniscus
/// into one continuous `ID2D1PathGeometry` so fill and specular rim have zero internal seams.
pub fn build_unified_liquid_shape(
    factory: &ID2D1Factory1,
    main: &CapsuleRect,
    droplet: Option<&CapsuleRect>,
    meniscus_strength: f32,
) -> Result<ID2D1PathGeometry> {
    if main.y <= 0.8 && main.h <= 15.0 && droplet.is_none() {
        return build_top_peek_bulge(factory, main);
    }
    unsafe {
        let mut current: ID2D1Geometry = factory
            .CreateRoundedRectangleGeometry(&main.to_d2d_rounded())?
            .into();

        if let Some(m_geom) = build_top_meniscus(factory, main, meniscus_strength)? {
            let out = factory.CreatePathGeometry()?;
            let sink = out.Open()?;
            let m_base: ID2D1Geometry = m_geom.into();
            current.CombineWithGeometry(&m_base, D2D1_COMBINE_MODE_UNION, None, 0.25, &sink)?;
            sink.Close()?;
            current = out.into();
        }

        if let Some(dr) = droplet {
            if dr.w > 4.0 && dr.h > 4.0 {
                if let Some(bridge) = build_liquid_bridge(factory, main, dr)? {
                    let out = factory.CreatePathGeometry()?;
                    let sink = out.Open()?;
                    let b_base: ID2D1Geometry = bridge.into();
                    current.CombineWithGeometry(
                        &b_base,
                        D2D1_COMBINE_MODE_UNION,
                        None,
                        0.25,
                        &sink,
                    )?;
                    sink.Close()?;
                    current = out.into();
                }

                let d_geom: ID2D1Geometry = factory
                    .CreateRoundedRectangleGeometry(&dr.to_d2d_rounded())?
                    .into();
                let out = factory.CreatePathGeometry()?;
                let sink = out.Open()?;
                current.CombineWithGeometry(&d_geom, D2D1_COMBINE_MODE_UNION, None, 0.25, &sink)?;
                sink.Close()?;
                current = out.into();
            }
        }

        // Convert to PathGeometry
        if let Ok(pg) = windows::core::Interface::cast::<ID2D1PathGeometry>(&current) {
            return Ok(pg);
        }
        let final_pg = factory.CreatePathGeometry()?;
        let sink = final_pg.Open()?;
        current.CombineWithGeometry(&current, D2D1_COMBINE_MODE_UNION, None, 0.25, &sink)?;
        sink.Close()?;
        Ok(final_pg.into())
    }
}
