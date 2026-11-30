use gloo_events::{EventListener, EventListenerOptions};
use html::Scope;
use wasm_bindgen::JsCast;
use web_sys::HtmlInputElement;

use crate::dom::IntoHtmlElement;

use yew::html::{IntoEventCallback, IntoPropValue};
use yew::prelude::*;

use crate::prelude::*;
use crate::props::{IntoOptionalRenderFn, RenderFn};
use crate::widget::{Container, Input, Tooltip, Trigger};

use pwt_macros::{builder, widget};

use crate::dom::align::{AlignOptions, AutoFloatingPlacement, GrowDirection, Point};

use crate::dom::focus::{FocusTracker, element_is_focusable, get_first_focusable};

/// Padding kept between the picker and the viewport edges, in pixels. Shared by the placement
/// fallbacks and the picker height cap so the two stay in sync.
const VIEWPORT_PADDING: f64 = 5.0;

/// Minimum space below the input, in pixels, for the picker to still open downward; below this it
/// opens upward instead (when there is more room above), biasing toward a normal downward dropdown.
const MIN_SPACE_BELOW: f64 = 160.0;

fn window_inner_height() -> Option<f64> {
    web_sys::window()?.inner_height().ok()?.as_f64()
}

/// Parameters passed to the [Dropdown] picker callback.
#[derive(Clone)]
pub struct DropdownController {
    link: Scope<PwtDropdown>,
    dropup: bool,
}

impl DropdownController {
    /// Change the [Dropdown] input element value.
    ///
    /// If the picker is currently shown, it is closed.
    pub fn change_value(&self, value: String) {
        self.link.send_message(Msg::ChangeValue(value));
    }

    /// Convenience function to generate Callback.
    pub fn on_select_callback<S: std::fmt::Display>(&self) -> Callback<S> {
        let controller = self.clone();
        Callback::from(move |key: S| {
            controller.change_value(key.to_string());
        })
    }

    /// Whether the picker should be rendered in "dropup" mode, meaning it is being rendered above
    /// the [Dropdown].
    pub fn dropup(&self) -> bool {
        self.dropup
    }
}
/// Base widget to implement [Combobox](crate::widget::form::Combobox) like widgets.
///
/// # Note
///
/// This widget does not interact with a form context, so it ignore
/// form context related properties like (name, required, submit,
/// submit_empty).
#[widget(pwt=crate, comp=PwtDropdown, @input, @element)]
#[derive(Clone, PartialEq, Properties)]
#[builder]
pub struct Dropdown {
    /// Make the input editable.
    ///
    /// This will be forced to `false` if you pass a `render_value` callback.
    #[prop_or_default]
    #[builder]
    pub editable: bool,

    /// Function to generate the picker widget.
    pub picker: RenderFn<DropdownController>,

    /// Tooltip for the input
    #[builder(IntoPropValue, into_prop_value)]
    #[prop_or_default]
    pub tip: Option<AttrValue>,

    /// Value change callback.
    #[builder_cb(IntoEventCallback, into_event_callback, String)]
    #[prop_or_default]
    pub on_change: Option<Callback<String>>,

    /// Sets the input to the provided value.
    #[builder(IntoPropValue, into_prop_value)]
    #[prop_or_default]
    pub value: Option<String>,

    /// Flag to indicate if the value is valid.
    #[prop_or(true)]
    #[builder]
    pub valid: bool,

    /// Sets the "aria-haspopup" property.
    #[builder(IntoPropValue, into_prop_value)]
    #[prop_or_default]
    pub popup_type: Option<AttrValue>,

    /// Display the output of this function instead of value.
    ///
    /// Note: dropdowns using this feature are not editable (editable property is ignored)!
    #[builder_cb(IntoOptionalRenderFn, into_optional_render_fn, AttrValue)]
    #[prop_or_default]
    pub render_value: Option<RenderFn<AttrValue>>,

    /// Icons to show on the left (false) or right(true) side of the input
    #[prop_or_default]
    #[builder]
    pub trigger: Vec<(Trigger, bool)>,

    /// Alignment options for the picker.
    #[builder(IntoPropValue, into_prop_value)]
    #[prop_or_default]
    pub align_options: Option<AlignOptions>,
}

impl Dropdown {
    // Create a new instance.
    pub fn new(picker: impl Into<RenderFn<DropdownController>>) -> Self {
        yew::props! { Self { picker: picker.into() } }
    }

    /// Builder style method to add an icon.
    pub fn with_trigger(mut self, trigger: impl Into<Trigger>, right: bool) -> Self {
        self.add_trigger(trigger, right);
        self
    }

    /// Method to add an icon.
    pub fn add_trigger(&mut self, trigger: impl Into<Trigger>, right: bool) {
        self.trigger.push((trigger.into(), right));
    }
}

pub enum Msg {
    TogglePicker,
    HidePicker,
    ShowPicker,
    ChangeValue(String),
    Input(String),
    MouseDownInput,
    FocusChange(bool),
    Dismiss,
}

fn input_key_action(
    key: &str,
    show: bool,
    is_composing: bool,
    key_code: u32,
) -> Option<(Msg, bool)> {
    // Some IMEs report the confirmation key outside composition but still use key code 229.
    if is_composing || key_code == 229 {
        return None;
    }
    match key {
        "Escape" | "Enter" if show => Some((Msg::HidePicker, true)),
        "Tab" if show => Some((Msg::Dismiss, false)),
        "ArrowDown" => Some((Msg::ShowPicker, true)),
        _ => None,
    }
}

#[doc(hidden)]
pub struct PwtDropdown {
    show: bool,
    last_show: bool, // track changes
    value: String,
    // fire on_change() event delayed, after the popover is closed, so that
    // other widget can grep the focus after a change (if the want)
    pending_change: bool,
    focus_on_field: bool,

    input_ref: NodeRef,
    picker_ref: NodeRef,
    dropdown_ref: NodeRef,
    picker_id: String,
    picker_placer: Option<AutoFloatingPlacement>,
    focus_tracker: FocusTracker,
    // whether the picker opens upward; decided once at open and drives both the placement and a
    // combobox filter's position
    dropup: bool,
    // dismiss-on-outside-interaction listeners, present only while the picker is open
    dismiss_listeners: Vec<EventListener>,
}

impl PwtDropdown {
    // focus the input elelent (after closing the dropdown popover)
    fn restore_focus(&mut self) {
        if let Some(el) = self.input_ref.cast::<web_sys::HtmlElement>() {
            let _ = el.focus();
        }
    }

    // Space above and below the input within the viewport, in pixels.
    fn dropdown_space(&self) -> Option<(f64, f64)> {
        let dropdown = self.dropdown_ref.clone().into_html_element()?;
        let window_height = window_inner_height()?;
        let rect = dropdown.get_bounding_client_rect();
        let above = rect.y();
        let below = window_height - (rect.y() + rect.height());
        Some((above, below))
    }

    fn update_picker_placer(&mut self, props: &Dropdown) {
        // Primary placement is the side chosen at open (see `dropup`), so the picker opens there
        // directly and never flips between below and above as content grows or a filter narrows.
        let default = if self.dropup {
            AlignOptions::new(Point::TopStart, Point::BottomStart, GrowDirection::None)
                .viewport_padding(VIEWPORT_PADDING)
                .align_width(true)
                .with_fallback_placement(
                    Point::BottomStart,
                    Point::TopStart,
                    GrowDirection::TopBottom,
                )
        } else {
            AlignOptions::new(Point::BottomStart, Point::TopStart, GrowDirection::None)
                .viewport_padding(VIEWPORT_PADDING)
                .align_width(true)
                .with_fallback_placement(Point::TopStart, Point::BottomStart, GrowDirection::None)
                .with_fallback_placement(
                    Point::BottomStart,
                    Point::TopStart,
                    GrowDirection::TopBottom,
                )
        };

        let align_options = props.align_options.clone().unwrap_or(default);
        self.picker_placer = match AutoFloatingPlacement::new(
            self.dropdown_ref.clone(),
            self.picker_ref.clone(),
            align_options,
        ) {
            Ok(placer) => Some(placer),
            Err(err) => {
                log::error!("error creating placer: {}", err.to_string());
                None
            }
        };
    }
}

impl Component for PwtDropdown {
    type Message = Msg;
    type Properties = Dropdown;

    fn create(ctx: &Context<Self>) -> Self {
        let focus_tracker = FocusTracker::new(ctx.link().callback(Msg::FocusChange));
        Self {
            show: false,
            last_show: false,
            pending_change: false,
            value: ctx.props().value.clone().unwrap_or_default(),
            focus_on_field: false,
            input_ref: NodeRef::default(),
            picker_ref: NodeRef::default(),
            dropdown_ref: NodeRef::default(),
            picker_id: crate::widget::get_unique_element_id(),
            picker_placer: None,
            focus_tracker,
            dropup: false,
            dismiss_listeners: Vec::new(),
        }
    }

    fn update(&mut self, ctx: &Context<Self>, msg: Self::Message) -> bool {
        let props = ctx.props();
        match msg {
            Msg::TogglePicker => {
                if props.input_props.disabled {
                    return false;
                }
                //log::info!("TogglePicker");
                yew::Component::update(
                    self,
                    ctx,
                    if self.show {
                        Msg::HidePicker
                    } else {
                        Msg::ShowPicker
                    },
                )
            }
            Msg::HidePicker => {
                if let Some(popover_node) = self.picker_ref.get() {
                    crate::hide_popover(popover_node);
                }
                self.show = false;
                self.restore_focus();
                if self.pending_change {
                    self.pending_change = false;
                    //log::info!("Pending Change {}", self.value);
                    if let Some(on_change) = &ctx.props().on_change {
                        on_change.emit(self.value.clone());
                    }
                }
                //log::info!("HidePicker {}", self.show);
                true
            }
            Msg::ShowPicker => {
                if props.input_props.disabled {
                    return false;
                }
                // decide the side before the picker renders so the filter ordering is right on the
                // first frame; only when we own the placement, as a custom align_options means the
                // caller controls the side.
                self.dropup = props.align_options.is_none()
                    && self
                        .dropdown_space()
                        .is_some_and(|(above, below)| below < MIN_SPACE_BELOW && above > below);
                self.show = true;
                true
            }
            Msg::ChangeValue(value) => {
                self.value = value;
                if self.show {
                    self.pending_change = true;
                    yew::Component::update(self, ctx, Msg::HidePicker)
                } else {
                    //log::info!("ChangeValue {} {}", key, value);
                    if let Some(on_change) = &ctx.props().on_change {
                        on_change.emit(self.value.clone());
                    }

                    true
                }
            }
            Msg::Input(value) => {
                //log::info!("Input {}", value);
                if props.editable {
                    self.value = value;
                    if let Some(on_change) = &ctx.props().on_change {
                        on_change.emit(self.value.clone());
                    }
                }
                true
            }
            Msg::MouseDownInput => {
                if ctx.props().editable {
                    self.focus_on_field = true;
                }
                true
            }
            Msg::FocusChange(has_focus) => {
                if !has_focus {
                    self.show = false;
                }
                true
            }
            Msg::Dismiss => {
                if !self.show {
                    return false;
                }
                self.show = false;
                // closing by interaction elsewhere does not grab focus back to the input, unlike
                // HidePicker; emit a pending change so a prior selection is not lost
                if self.pending_change {
                    self.pending_change = false;
                    if let Some(on_change) = &ctx.props().on_change {
                        on_change.emit(self.value.clone());
                    }
                }
                true
            }
        }
    }

    fn view(&self, ctx: &Context<Self>) -> Html {
        let props = ctx.props();

        let disabled = props.input_props.disabled;
        let editable = props.editable;

        let onclick = ctx.link().batch_callback(move |e: MouseEvent| {
            let event = e.unchecked_into::<Event>();
            event.stop_propagation();
            // toggle on click only when the field is not editable
            if editable {
                vec![Msg::MouseDownInput, Msg::ShowPicker]
            } else {
                vec![Msg::TogglePicker]
            }
        });
        let trigger_onclick = ctx.link().callback(move |e: MouseEvent| {
            let event = e.unchecked_into::<Event>();
            event.stop_propagation();
            Msg::TogglePicker
        });

        let onkeydown = Callback::from({
            let link = ctx.link().clone();
            let show = self.show;
            move |event: KeyboardEvent| {
                // Keyboard-like synthetic events need not provide composition properties.
                let is_composing = js_sys::Reflect::get(&event, &"isComposing".into())
                    .ok()
                    .and_then(|value| value.as_bool())
                    .unwrap_or(false);
                let key_code = js_sys::Reflect::get(&event, &"keyCode".into())
                    .ok()
                    .and_then(|value| value.as_f64())
                    .unwrap_or_default() as u32;
                if let Some((message, cancel)) =
                    input_key_action(&crate::dom::event_key(&event), show, is_composing, key_code)
                {
                    link.send_message(message);
                    if cancel {
                        event.prevent_default();
                        event.stop_propagation();
                    }
                }
            }
        });

        let oninput = ctx.link().callback(|event: InputEvent| {
            let input: HtmlInputElement = event.target_unchecked_into();
            Msg::Input(input.value())
        });

        let controller = DropdownController {
            link: ctx.link().clone(),
            dropup: self.dropup,
        };

        let data_show = self.show.then_some("true");

        let value = props.value.clone().unwrap_or_else(|| self.value.clone());

        let input: Html = if let Some(render_value) = &props.render_value {
            let rendered_value = if let Some(placeholder) = &props.input_props.placeholder {
                if value.is_empty() {
                    Container::new()
                        .with_child(placeholder)
                        .class("pwt-opacity-50")
                        .into()
                } else {
                    render_value.apply(&AttrValue::from(value.clone()))
                }
            } else {
                render_value.apply(&AttrValue::from(value.clone()))
            };

            Container::new()
                .listeners(&props.listeners)
                .class("pwt-flex-fill")
                .class("pwt-input-content")
                .class((!props.editable).then_some("non-editable"))
                .attribute(
                    "tabindex",
                    props.input_props.tabindex.unwrap_or(0).to_string(),
                )
                .attribute("role", "combobox")
                .attribute("aria-expanded", if self.show { "true" } else { "false" })
                .attribute("aria-controls", self.picker_id.clone())
                .attribute("aria-haspopup", props.popup_type.clone())
                .attribute("aria-required", props.input_props.required.then_some(""))
                .attribute("aria-label", props.input_props.aria_label.clone())
                .attribute("aria-labelledby", props.input_props.label_id.clone())
                .attribute("aria-live", "assertive")
                .with_child(rendered_value)
                .with_child(
                    Input::new()
                        .name(props.input_props.name.clone())
                        .disabled(props.input_props.disabled)
                        .required(props.input_props.required)
                        .onpointerdown(ctx.link().callback(|_| Msg::MouseDownInput))
                        .attribute("value", value)
                        .attribute("type", "hidden"),
                )
                .onkeydown(onkeydown)
                .into_html_with_ref(self.input_ref.clone())
        } else {
            Input::new()
                .with_input_props(&props.input_props)
                .listeners(&props.listeners)
                .class("pwt-flex-fill")
                .class((!props.editable).then_some("non-editable"))
                .attribute("value", value)
                .attribute("type", "text")
                .attribute("role", "combobox")
                .attribute("readonly", (!props.editable).then_some(""))
                .attribute("aria-expanded", if self.show { "true" } else { "false" })
                .attribute("aria-controls", self.picker_id.clone())
                .attribute("aria-haspopup", props.popup_type.clone())
                .oninput(oninput)
                .onpointerdown(ctx.link().callback(|_| Msg::MouseDownInput))
                .onkeydown(onkeydown)
                .into_html_with_ref(self.input_ref.clone())
        };

        let trigger_cls = classes! {
            "fa",
            "pwt-dropdown-icon",
            "pwt-pointer",
            if self.show { "fa-angle-up" } else { "fa-angle-down" },
            disabled.then_some("disabled"),
        };

        let mut select = Container::new()
            .class("pwt-input")
            .class("pwt-input-type-text")
            .class(self.show.then_some("picker-open"))
            .class(disabled.then_some("disabled"))
            .class("pwt-w-100")
            .class(if props.valid {
                "is-valid"
            } else {
                "is-invalid"
            })
            .onclick(onclick);

        // Always create the same children, so that adding a trigger (e.g. the clear trigger of a
        // selector) does not replace the input element, which would lose the focus.
        let mut left_triggers = Container::new().style("display", "contents");
        let mut right_triggers = Container::new().style("display", "contents");

        for (trigger, right) in &props.trigger {
            let outer_class = "pwt-flex-fill-first-child pwt-d-flex pwt-align-self-center";
            let trigger = html! {<div class={outer_class}>{trigger}</div>};
            if *right {
                right_triggers.add_child(trigger);
            } else {
                left_triggers.add_child(trigger);
            }
        }

        select.add_child(left_triggers);
        select.add_child(input);
        select.add_child(right_triggers);

        select
            .add_child(html! {<i onclick={trigger_onclick} tabindex="-1" class={trigger_cls}></i>});

        let dropdown = Container::new()
            .onfocusin(self.focus_tracker.get_focus_callback(true))
            .onfocusout(self.focus_tracker.get_focus_callback(false))
            .with_child(select.into_html_with_ref(self.dropdown_ref.clone()))
            .with_child(
                Container::new()
                    .attribute("popover", "manual")
                    .attribute("tabindex", "-1")
                    .class("pwt-dialog")
                    .class("pwt-dropdown")
                    .attribute("id", self.picker_id.clone())
                    .attribute("data-show", data_show)
                    .onkeydown(ctx.link().batch_callback(|event: KeyboardEvent| {
                        if crate::dom::event_key(&event) == "Escape" {
                            // handle escape ourselves since it's a non modal popover
                            event.prevent_default();
                            event.stop_propagation();
                            Some(Msg::HidePicker)
                        } else {
                            None
                        }
                    }))
                    .oncancel(ctx.link().callback(|event: Event| {
                        event.stop_propagation();
                        event.prevent_default();
                        Msg::HidePicker
                    }))
                    .with_optional_child(self.show.then(|| props.picker.apply(&controller)))
                    .into_html_with_ref(self.picker_ref.clone()),
            );

        let mut tooltip = Tooltip::new(dropdown).with_std_props(&props.std_props);

        if !self.show {
            tooltip.set_tip(props.tip.clone());
        }

        tooltip.into()
    }

    fn destroy(&mut self, _ctx: &Context<Self>) {
        // always close the popover
        if let Some(popover) = self.picker_ref.get() {
            crate::hide_popover(popover);
        }
    }

    fn rendered(&mut self, ctx: &Context<Self>, first_render: bool) {
        if first_render {
            let props = ctx.props();

            if props.input_props.autofocus {
                if let Some(el) = self.input_ref.cast::<web_sys::HtmlElement>() {
                    let _ = el.focus();
                }
            }
        }

        if self.show != self.last_show {
            self.last_show = self.show;
            if let Some(popover_node) = self.picker_ref.get() {
                if self.show {
                    crate::show_popover(popover_node);

                    // cap the height to the side it opens toward so a long list scrolls instead of
                    // overflowing; only when we own the placement (a custom align_options sizes it)
                    if ctx.props().align_options.is_none()
                        && let (Some(picker), Some((above, below))) = (
                            self.picker_ref.clone().into_html_element(),
                            self.dropdown_space(),
                        )
                    {
                        let space = if self.dropup { above } else { below };
                        let max_height = (space - VIEWPORT_PADDING).max(0.0);
                        let _ = picker
                            .style()
                            .set_property("max-height", &format!("{max_height}px"));
                    }
                    self.update_picker_placer(ctx.props());

                    if self.focus_on_field {
                        if let Some(el) = self.input_ref.cast::<web_sys::HtmlElement>() {
                            let _ = el.focus();
                        }
                    } else {
                        focus_selected_element(&self.picker_ref);
                    }

                    // While open, dismiss the picker on a pointer-down outside it (such as grabbing
                    // a dialog to move or resize it), a window resize, or a page scroll, so it is
                    // not stranded at its open position. Capture phase so a stopped-propagation
                    // handler cannot hide the event.
                    let document = gloo_utils::document();
                    let outside_pointerdown = {
                        let link = ctx.link().clone();
                        let picker_ref = self.picker_ref.clone();
                        let dropdown_ref = self.dropdown_ref.clone();
                        EventListener::new_with_options(
                            &document,
                            "pointerdown",
                            EventListenerOptions::run_in_capture_phase(),
                            move |event| {
                                if !event_target_within(event, &[&picker_ref, &dropdown_ref]) {
                                    link.send_message(Msg::Dismiss);
                                }
                            },
                        )
                    };
                    let ancestor_scroll = {
                        let link = ctx.link().clone();
                        let dropdown_ref = self.dropdown_ref.clone();
                        EventListener::new_with_options(
                            &document,
                            "scroll",
                            EventListenerOptions::run_in_capture_phase(),
                            move |event| {
                                // Only a scrolling ancestor moves the field away from the picker.
                                // Scrolling the picker, unrelated panes, or the input (which fires
                                // `scroll` to bring the caret into view) leaves the field in place.
                                if event_target_is_ancestor(event, &dropdown_ref) {
                                    link.send_message(Msg::Dismiss);
                                }
                            },
                        )
                    };
                    let on_resize = {
                        let link = ctx.link().clone();
                        EventListener::new(&gloo_utils::window(), "resize", move |_| {
                            link.send_message(Msg::Dismiss);
                        })
                    };
                    self.dismiss_listeners = vec![outside_pointerdown, ancestor_scroll, on_resize];
                } else {
                    crate::hide_popover(popover_node);
                    self.dismiss_listeners.clear();
                    // The placer lives only while the picker shows: aligning a
                    // hidden picker is wasted work, and its size observer would
                    // keep realigning it on every layout change. Opening
                    // creates a fresh one above.
                    self.picker_placer = None;
                }
            }
        }

        // keep the placement fresh for content growth and a webkit/Safari re-align bug
        if let Some(placer) = &self.picker_placer {
            if let Err(err) = placer.update() {
                log::error!("error updating placement: {}", err.to_string());
            }
        }

        self.focus_on_field = false;
    }
}

fn event_target_within(event: &web_sys::Event, node_refs: &[&NodeRef]) -> bool {
    let Some(target) = event.target() else {
        return false;
    };
    let Ok(node) = target.dyn_into::<web_sys::Node>() else {
        return false;
    };
    node_refs
        .iter()
        .any(|node_ref| node_ref.get().is_some_and(|el| el.contains(Some(&node))))
}

/// Whether the event's target is a strict ancestor of the node, such as the document or a scrolling
/// pane around it.
fn event_target_is_ancestor(event: &web_sys::Event, node_ref: &NodeRef) -> bool {
    let Some(target) = event.target() else {
        return false;
    };
    let Ok(target) = target.dyn_into::<web_sys::Node>() else {
        return false;
    };
    node_ref
        .get()
        .is_some_and(|node| !target.is_same_node(Some(&node)) && target.contains(Some(&node)))
}

#[cfg(test)]
mod tests {
    use super::{Msg, input_key_action};

    #[test]
    fn composition_keys_do_not_command_or_cancel() {
        for key in ["Enter", "Escape", "Tab", "ArrowDown"] {
            for show in [false, true] {
                assert!(input_key_action(key, show, true, 13).is_none());
                assert!(input_key_action(key, show, false, 229).is_none());
            }
        }
        assert!(matches!(
            input_key_action("Enter", true, false, 13),
            Some((Msg::HidePicker, true))
        ));
        assert!(input_key_action("Enter", false, false, 13).is_none());
    }

    #[test]
    fn tab_dismisses_without_canceling_focus_movement() {
        assert!(matches!(
            input_key_action("Tab", true, false, 9),
            Some((Msg::Dismiss, false))
        ));
        assert!(input_key_action("Tab", false, false, 9).is_none());
    }
}

// Focus selected element
// Note: this scrolls the selected element into the view.
pub fn focus_selected_element(node_ref: &NodeRef) {
    if let Some(el) = node_ref.cast::<web_sys::HtmlElement>() {
        if let Ok(Some(selected_el)) = el.query_selector(".selected") {
            let selected_el = selected_el.dyn_into::<web_sys::HtmlElement>().unwrap();
            if element_is_focusable(&selected_el) {
                let _ = selected_el.focus();
            } else if let Some(focusable_el) = get_first_focusable(selected_el.into()) {
                let _ = focusable_el.focus();
            }
        }
    }
}
