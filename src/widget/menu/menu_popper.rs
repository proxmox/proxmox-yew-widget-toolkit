use yew::prelude::*;

use crate::dom::align::{AlignOptions, GrowDirection, Point, align_to};

pub struct MenuPopper {
    content_ref: NodeRef,
    submenu_ref: NodeRef,
    align_options: Option<AlignOptions>,
    prefer_bottom: bool,
}

impl MenuPopper {
    pub fn new(content_ref: NodeRef, submenu_ref: NodeRef, prefer_bottom: bool) -> Self {
        Self {
            content_ref,
            submenu_ref,
            prefer_bottom,
            align_options: None,
        }
    }

    pub fn update_refs(&mut self, base: NodeRef, submenu: NodeRef) {
        self.content_ref = base;
        self.submenu_ref = submenu;
    }

    pub fn update(&mut self) {
        if self.align_options.is_none() {
            self.align_options = Some(if self.prefer_bottom {
                AlignOptions::new(Point::BottomStart, Point::TopStart, GrowDirection::StartEnd)
                    .align_width(true)
                    .offset(0.0, 1.0)
                    .viewport_padding(5.0)
                    // above, before trying next to it, where it would cover what is beside the
                    // base
                    .with_fallback_placement(
                        Point::TopStart,
                        Point::BottomStart,
                        GrowDirection::StartEnd,
                    )
                    .with_fallback_placement(
                        Point::TopEnd,
                        Point::TopStart,
                        GrowDirection::TopBottom,
                    )
                    .with_fallback_placement(
                        Point::TopStart,
                        Point::TopEnd,
                        GrowDirection::TopBottom,
                    )
            } else {
                AlignOptions::new(Point::TopEnd, Point::TopStart, GrowDirection::TopBottom)
                    .viewport_padding(5.0)
                    .offset(1.0, 0.0)
                    .align_width(true)
                    .with_fallback_placement(
                        Point::TopStart,
                        Point::TopEnd,
                        GrowDirection::TopBottom,
                    )
            });
        }

        if let Err(err) = align_to(
            &self.content_ref,
            &self.submenu_ref,
            self.align_options.clone(),
        ) {
            log::error!("could not position menu: {}", err.to_string());
        }
    }
}
