use yew::prelude::*;

use gloo_timers::callback::Timeout;

use crate::dom::DomSizeObserver;
use crate::props::{ContainerBuilder, EventSubscriber, IntoVTag, WidgetBuilder};
use crate::widget::Container;

use pwt_macros::widget;

/// Scroll mode for [MiniScroll].
#[derive(Copy, Clone, PartialEq)]
pub enum MiniScrollMode {
    /// Use native browser scrollbars.
    ///
    /// This uses custom CSS styling to make the scollbars as small as possible.
    Native,
    /// Use arrow buttons at left and right side.
    Arrow,
}

/// Scroll content horizontally using minimalistic srollbar.
///
/// This widget provides scrolling for horizontal containers like toolbars or
/// tab-panel headers, where normal browser scrollbars are visually too heavy.
#[widget(pwt=crate, comp=PwtMiniScroll, @element)]
#[derive(Clone, PartialEq, Properties)]
pub struct MiniScroll {
    content: Html,

    /// Scroll mode. User native scroll bars (default) or custom arrow buttons.
    #[prop_or(MiniScrollMode::Native)]
    scroll_mode: MiniScrollMode,
}

impl MiniScroll {
    /// Creates a new instance.
    pub fn new(content: impl Into<Html>) -> Self {
        yew::props!(Self {
            content: content.into()
        })
    }

    /// Builder style method to set the scroll mode.
    pub fn scroll_mode(mut self, scroll_mode: MiniScrollMode) -> Self {
        self.set_scroll_mode(scroll_mode);
        self
    }

    /// Method to set the scroll mode.
    pub fn set_scroll_mode(&mut self, scroll_mode: MiniScrollMode) {
        self.scroll_mode = scroll_mode;
    }
}

#[doc(hidden)]
pub enum Msg {
    ScrollResize,
    ContentResize(f64, f64),
    Wheel(f64),
    /// The content scrolled, by whatever moved it.
    Scrolled,
    Scroll,
    ScrollStop,
    ScrollLeft,
    ScrollRight,
}

/// How long an arrow has to be held down before the content scrolls continuously.
const HOLD_DELAY_MS: u32 = 400;

enum ScrollMode {
    None,
    Left,
    Right,
}

#[doc(hidden)]
pub struct PwtMiniScroll {
    handle_ref: NodeRef,
    scroll_ref: NodeRef,
    content_ref: NodeRef,
    content_size_observer: Option<DomSizeObserver>,
    scroll_size_observer: Option<DomSizeObserver>,
    width: f64,
    full_width: f64,
    content_width: f64,
    content_height: f64,
    pos: f64,
    scroll_mode: ScrollMode,
    scroll_timeout: Option<Timeout>,
}

impl PwtMiniScroll {
    fn measured_width(node_ref: &NodeRef) -> f64 {
        node_ref
            .cast::<web_sys::Element>()
            .map(|el| el.get_bounding_client_rect().width())
            .unwrap_or_default()
    }

    /// Where the content is scrolled to, from 0 at its start to 1 at its end.
    fn scrolled_pos(&self) -> f64 {
        let diff = self.content_width - self.width;
        match self.scroll_ref.cast::<web_sys::Element>() {
            Some(el) if diff > 0.0 => (el.scroll_left() as f64 / diff).clamp(0.0, 1.0),
            _ => 0.0,
        }
    }

    /// Scrolls by half the visible width at once, so that a click on an arrow moves the content,
    /// and keeps scrolling smoothly while the arrow is held down past a short delay.
    fn start_scroll(&mut self, ctx: &Context<Self>, mode: ScrollMode) {
        let Some(el) = self.scroll_ref.cast::<web_sys::Element>() else {
            return;
        };
        let width = el.get_bounding_client_rect().width();
        let diff = self.content_width - width;
        if diff <= 0.0 {
            return;
        }
        let step = match mode {
            ScrollMode::Left => -width / 2.0,
            ScrollMode::Right => width / 2.0,
            ScrollMode::None => return,
        };
        let left = (el.scroll_left() as f64 + step).clamp(0.0, diff);
        el.set_scroll_left(left as i32);
        self.pos = left / diff;
        if self.pos <= 0.0 || self.pos >= 1.0 {
            self.scroll_mode = ScrollMode::None;
            return;
        }
        self.scroll_mode = mode;
        let link = ctx.link().clone();
        self.scroll_timeout = Some(Timeout::new(HOLD_DELAY_MS, move || {
            link.send_message(Msg::Scroll);
        }));
    }

    fn set_scroll_timeout(&mut self, ctx: &Context<Self>) {
        if self.scroll_timeout.is_some() {
            return;
        }
        let link = ctx.link().clone();
        self.scroll_timeout = Some(Timeout::new(1, move || {
            link.send_message(Msg::Scroll);
        }));
    }
}

impl Component for PwtMiniScroll {
    type Message = Msg;
    type Properties = MiniScroll;

    fn create(_ctx: &Context<Self>) -> Self {
        Self {
            handle_ref: NodeRef::default(),
            scroll_ref: NodeRef::default(),
            content_ref: NodeRef::default(),
            content_size_observer: None,
            scroll_size_observer: None,
            width: 0f64,
            full_width: 0f64,
            content_width: 0f64,
            content_height: 0f64,
            pos: 0f64,
            scroll_mode: ScrollMode::None,
            scroll_timeout: None,
        }
    }

    fn update(&mut self, ctx: &Context<Self>, msg: Self::Message) -> bool {
        match msg {
            Msg::ScrollLeft => {
                self.start_scroll(ctx, ScrollMode::Left);
                true
            }
            Msg::ScrollRight => {
                self.start_scroll(ctx, ScrollMode::Right);
                true
            }
            Msg::ScrollResize => {
                // The scroll area gives up the arrows' width while they are shown, so it only adds
                // up to the full width with the arrow width read in the same layout.
                self.width = Self::measured_width(&self.scroll_ref);
                self.full_width = self.width + 2.0 * Self::measured_width(&self.handle_ref);
                if matches!(self.scroll_mode, ScrollMode::None) {
                    self.pos = self.scrolled_pos();
                }
                true
            }
            Msg::ContentResize(width, height) => {
                self.content_width = width;
                self.content_height = height;
                if matches!(self.scroll_mode, ScrollMode::None) {
                    self.pos = self.scrolled_pos();
                }
                true
            }
            Msg::Scroll => {
                self.scroll_timeout = None;

                let el = match self.scroll_ref.cast::<web_sys::Element>() {
                    None => return false,
                    Some(el) => el,
                };

                let width = el.get_bounding_client_rect().width();
                let diff = self.content_width - width;

                if diff <= 0f64 {
                    el.set_scroll_left(0);
                    self.pos = 0.0;
                    self.scroll_timeout = None;
                    return true;
                }

                let inc = (1.0 / diff) * 2.0;

                match self.scroll_mode {
                    ScrollMode::None => {
                        return true;
                    }
                    ScrollMode::Right => {
                        self.pos = (self.pos + inc).min(1.0);
                        el.set_scroll_left((diff * self.pos) as i32);
                        if self.pos == 1f64 {
                            self.scroll_mode = ScrollMode::None;
                            return true;
                        }
                    }
                    ScrollMode::Left => {
                        self.pos = (self.pos - inc).max(0f64);
                        el.set_scroll_left((diff * self.pos) as i32);
                        if self.pos == 0f64 {
                            self.scroll_mode = ScrollMode::None;
                            return true;
                        }
                    }
                }

                self.set_scroll_timeout(ctx);

                true
            }
            Msg::ScrollStop => {
                self.scroll_mode = ScrollMode::None;
                self.scroll_timeout = None;
                true
            }
            Msg::Scrolled => {
                // Keyboard focus, a scrolled-to child or the app can scroll the content too, even
                // before it was measured; read the position back here and on every resize so the
                // arrows reflect it. The arrows' own stepping already keeps it.
                if !matches!(self.scroll_mode, ScrollMode::None) {
                    return false;
                }
                let pos = self.scrolled_pos();
                let ends = |pos: f64| (pos <= 0.0, pos >= 1.0);
                let changed = ends(pos) != ends(self.pos);
                self.pos = pos;
                changed
            }
            Msg::Wheel(delta_y) => {
                let el = match self.scroll_ref.cast::<web_sys::Element>() {
                    None => return false,
                    Some(el) => el,
                };

                let new_left = el.scroll_left() as f64 + delta_y;
                self.pos = (new_left / (self.content_width - self.width)).clamp(0.0, 1.0);
                el.set_scroll_left(new_left as i32);
                true
            }
        }
    }

    fn view(&self, ctx: &Context<Self>) -> Html {
        let props = ctx.props();

        let content = Container::new()
            .class("pwt-d-flex pwt-flex-fill")
            .with_child(props.content.clone())
            .into_html_with_ref(self.content_ref.clone());

        let arrow_mode = props.scroll_mode == MiniScrollMode::Arrow;

        let scroll = Container::new()
            .class(if arrow_mode {
                "pwt-mini-scroll-content-arrow"
            } else {
                "pwt-mini-scroll-content-native"
            })
            .with_child(content)
            .onwheel({
                let link = ctx.link().clone();
                move |event: WheelEvent| {
                    event.prevent_default();
                    link.send_message(Msg::Wheel(event.delta_y()))
                }
            })
            .onscroll(ctx.link().callback(|_| Msg::Scrolled))
            .into_html_with_ref(self.scroll_ref.clone());

        let arrow_visible = arrow_mode && self.content_width > self.full_width;

        let left = Container::new()
            .class("pwt-mini-scroll-left-arrow")
            .class(arrow_visible.then_some("visible"))
            .class((self.pos <= 0.0).then_some("disabled"))
            .with_child(html! {<i class="fa fa-chevron-left"/>})
            .onpointerdown(ctx.link().callback(|_| Msg::ScrollLeft))
            .onpointerout(ctx.link().callback(|_| Msg::ScrollStop))
            .onpointerup(ctx.link().callback(|_| Msg::ScrollStop))
            .into_html_with_ref(self.handle_ref.clone());

        let right = Container::new()
            .class("pwt-mini-scroll-right-arrow")
            .class(arrow_visible.then_some("visible"))
            .class((self.pos >= 1.0).then_some("disabled"))
            .with_child(html! {<i class="fa fa-chevron-right"/>})
            .onpointerdown(ctx.link().callback(|_| Msg::ScrollRight))
            .onpointerout(ctx.link().callback(|_| Msg::ScrollStop))
            .onpointerup(ctx.link().callback(|_| Msg::ScrollStop));

        yew::props!(Container {
            std_props: props.std_props.clone(),
            listeners: props.listeners.clone(),
        })
        .class("pwt-mini-scroll")
        .with_child(left)
        .with_child(scroll)
        .with_child(right)
        .into()
    }

    fn rendered(&mut self, ctx: &Context<Self>, first_render: bool) {
        if first_render {
            if let Some(el) = self.scroll_ref.cast::<web_sys::Element>() {
                let link = ctx.link().clone();
                let size_observer = DomSizeObserver::new(&el, move |_: (f64, f64)| {
                    link.send_message(Msg::ScrollResize);
                });
                self.scroll_size_observer = Some(size_observer);
            }
            if let Some(el) = self.content_ref.cast::<web_sys::Element>() {
                let link = ctx.link().clone();
                let size_observer = DomSizeObserver::new(&el, move |(width, height)| {
                    link.send_message(Msg::ContentResize(width, height));
                });
                self.content_size_observer = Some(size_observer);
            }
        }
    }
}
