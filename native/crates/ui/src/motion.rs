//! Desktop's CSS transitions and animations.
//!
//! GPUI turns and scales SVGs, but not other elements, so [`spin`] is Desktop's own animation
//! while panels move by their size, position and opacity. Everything here ends at once when
//! the app is asked to reduce motion.

pub(crate) use gpui::AnimationExt;
use gpui::{
    AnyElement, App, Bounds, Element, ElementId, GlobalElementId, InspectorElementId, IntoElement,
    LayoutId, Pixels, Styled, Svg, TimedTransformation, Transformation, Window, div,
};
use std::time::Duration;

/// A CSS `cubic-bezier()` timing function.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Curve(f32, f32, f32, f32);

/// CSS `ease`.
pub(crate) const EASE: Curve = Curve(0.25, 0.1, 0.25, 1.);
/// CSS `ease-in`.
pub(crate) const EASE_IN: Curve = Curve(0.42, 0., 1., 1.);
/// CSS `ease-out`.
pub(crate) const EASE_OUT: Curve = Curve(0., 0., 0.58, 1.);
/// CSS `ease-in-out`.
pub(crate) const EASE_IN_OUT: Curve = Curve(0.42, 0., 0.58, 1.);
/// `--easing-ease-out-back`, which passes its end before settling there.
pub(crate) const EASE_OUT_BACK: Curve = Curve(0.175, 0.885, 0.32, 1.275);
/// `--easing-ease-out-quint`.
pub(crate) const EASE_OUT_QUINT: Curve = Curve(0.23, 1., 0.32, 1.);

impl Curve {
    /// The eased progress at `time`, both from 0 to 1.
    pub(crate) fn at(self, time: f32) -> f32 {
        if time <= 0. {
            return 0.;
        }
        if time >= 1. {
            return 1.;
        }
        let Curve(x1, y1, x2, y2) = self;
        let axis = |a: f32, b: f32, s: f32| {
            let r = 1. - s;
            3. * r * r * s * a + 3. * r * s * s * b + s * s * s
        };
        // x grows with s on every CSS curve, so halving finds the s that `time` is at.
        let (mut low, mut high) = (0., 1.);
        for _ in 0..20 {
            let middle = (low + high) / 2.;
            if axis(x1, x2, middle) < time {
                low = middle;
            } else {
                high = middle;
            }
        }
        axis(y1, y2, (low + high) / 2.)
    }
}

/// One CSS transition: `<duration> <curve> <delay>`, in milliseconds.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Motion {
    duration: u64,
    curve: Curve,
    delay: u64,
}

impl Motion {
    pub(crate) const fn new(duration: u64, curve: Curve) -> Self {
        Self {
            duration,
            curve,
            delay: 0,
        }
    }

    pub(crate) const fn after(mut self, delay: u64) -> Self {
        self.delay = delay;
        self
    }

    /// How long the transition takes with its delay.
    pub(crate) const fn total(self) -> Duration {
        Duration::from_millis(self.delay + self.duration)
    }

    /// The eased progress `elapsed` after the start.
    pub(crate) fn at(self, elapsed: Duration) -> f32 {
        let run = elapsed.saturating_sub(Duration::from_millis(self.delay));
        self.curve
            .at(run.as_secs_f32() / Duration::from_millis(self.duration).as_secs_f32())
    }
}

/// Desktop's `.spin`: one clockwise turn a second for as long as the icon is shown. The window
/// turns the painted icon itself, without rendering the view again.
pub(crate) fn spin(icon: Svg) -> Svg {
    icon.with_timed_transformation(TimedTransformation::rotation(
        Duration::from_secs(1),
        Transformation::default(),
    ))
}

type Now = std::time::Instant;
/// Builds this frame's element from the last frame's state, and says whether to draw another.
type Step<S> = Box<dyn FnOnce(Option<S>, Now, bool) -> (AnyElement, S, bool)>;

/// An element whose appearance depends on when its state last changed.
pub(crate) struct Animated<S: 'static> {
    id: ElementId,
    step: Option<Step<S>>,
}

impl<S: 'static> Animated<S> {
    fn new(
        id: impl Into<ElementId>,
        step: impl FnOnce(Option<S>, Now, bool) -> (AnyElement, S, bool) + 'static,
    ) -> Self {
        Self {
            id: id.into(),
            step: Some(Box::new(step)),
        }
    }
}

impl<S: 'static> Element for Animated<S> {
    type RequestLayoutState = AnyElement;
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        Some(self.id.clone())
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        id: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, AnyElement) {
        let now = cx.background_executor().now();
        let still = cx.reduce_motion();
        let step = self.step.take().expect("laid out once");
        window.with_element_state(id.expect("has an id"), |state, window| {
            let (mut element, state, running) = step(state, now, still);
            if running {
                window.request_animation_frame();
            }
            ((element.request_layout(window, cx), element), state)
        })
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        element: &mut AnyElement,
        window: &mut Window,
        cx: &mut App,
    ) {
        element.prepaint(window, cx);
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        element: &mut AnyElement,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        element.paint(window, cx);
    }
}

/// Where a [`follow`]ed value comes from, where it goes, and since when.
pub(crate) struct Course {
    from: f32,
    to: f32,
    start: Now,
}

/// A CSS transition of one value: each new `target` is approached from wherever the value is
/// then. The first one is approached from `initial`.
pub(crate) fn follow<E: IntoElement>(
    id: impl Into<ElementId>,
    initial: f32,
    target: f32,
    motion: Motion,
    render: impl FnOnce(f32) -> E + 'static,
) -> Animated<Course> {
    Animated::new(id, move |course: Option<Course>, now, still| {
        let mut course = course.unwrap_or(Course {
            from: initial,
            to: initial,
            start: now,
        });
        let at = |course: &Course| {
            course.from + (course.to - course.from) * motion.at(now.duration_since(course.start))
        };
        if course.to != target {
            course = Course {
                from: at(&course),
                to: target,
                start: now,
            };
        }
        if still {
            course.from = target;
        }
        let running = course.from != course.to && now.duration_since(course.start) < motion.total();
        let value = if running { at(&course) } else { course.to };
        (render(value).into_any_element(), course, running)
    })
}

/// How far a [`presence`] has come: the time since its content appeared or went away.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Phase {
    Entering(Duration),
    Leaving(Duration),
}

/// Whether the pointer is over the element that uses the returned listener as its `on_hover`,
/// for a transition that `.hover()` can't run.
pub(crate) fn hovered(
    id: impl Into<ElementId>,
    window: &mut Window,
    cx: &mut App,
) -> (bool, impl Fn(&bool, &mut Window, &mut App) + 'static) {
    let state = window.use_keyed_state(id, cx, |_, _| false);
    // On Windows the window redraws when the pointer leaves it, without a final `on_hover`.
    let over = *state.read(cx) && window.is_window_hovered();
    let listener = move |over: &bool, _: &mut Window, cx: &mut App| {
        state.update(cx, |state, cx| {
            if *state != *over {
                *state = *over;
                cx.notify();
            }
        })
    };
    (over, listener)
}

/// The content a [`presence`] last showed, and when it changed between shown and gone.
pub(crate) struct Shown<T> {
    content: T,
    leaving: bool,
    start: Now,
}

/// React's `CSSTransition`: content that enters over `enter` and, once gone, leaves over
/// `exit`. `render` gets the content's element, or for content that is gone what `ghost`
/// makes of the last `T`: a picture of it, which must not take input.
pub(crate) fn presence<T: 'static, E: IntoElement>(
    id: impl Into<ElementId>,
    shown: Option<(T, AnyElement)>,
    enter: Duration,
    exit: Duration,
    ghost: impl FnOnce(&T) -> AnyElement + 'static,
    render: impl FnOnce(AnyElement, Phase) -> E + 'static,
) -> Animated<Option<Shown<T>>> {
    Animated::new(id, move |last: Option<Option<Shown<T>>>, now, still| {
        let last = last.flatten();
        // Out of the flow, so that nothing takes a flex gap.
        let nothing = || div().absolute().into_any_element();
        match shown {
            Some((content, element)) => {
                let start = last
                    .filter(|last| !last.leaving)
                    .map_or(now, |last| last.start);
                let elapsed = if still {
                    enter
                } else {
                    now.duration_since(start).min(enter)
                };
                (
                    render(element, Phase::Entering(elapsed)).into_any_element(),
                    Some(Shown {
                        content,
                        leaving: false,
                        start,
                    }),
                    elapsed < enter,
                )
            }
            None => {
                let Some(last) = last else {
                    return (nothing(), None, false);
                };
                let start = if last.leaving { last.start } else { now };
                let elapsed = now.duration_since(start);
                if still || elapsed >= exit {
                    return (nothing(), None, false);
                }
                let element = ghost(&last.content);
                (
                    render(element, Phase::Leaving(elapsed)).into_any_element(),
                    Some(Shown {
                        content: last.content,
                        leaving: true,
                        start,
                    }),
                    true,
                )
            }
        }
    })
}

/// Content that plays its entrance over `enter` whenever `key` changes, but not when it is
/// first shown: React's `TransitionGroup` without `appear`.
pub(crate) fn replaced<E: IntoElement>(
    id: impl Into<ElementId>,
    key: ElementId,
    enter: Duration,
    render: impl FnOnce(Duration) -> E + 'static,
) -> Animated<(ElementId, Option<Now>)> {
    Animated::new(
        id,
        move |last: Option<(ElementId, Option<Now>)>, now, still| {
            let start = match last {
                Some((shown, start)) if shown == key => start,
                Some(_) => Some(now),
                None => None,
            };
            let elapsed = start
                .filter(|_| !still)
                .map_or(enter, |start| now.duration_since(start).min(enter));
            (
                render(elapsed).into_any_element(),
                (key, start),
                elapsed < enter,
            )
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{Context, Render, TestAppContext, px, size};
    use std::{cell::RefCell, rc::Rc};

    #[test]
    fn curves_match_css() {
        for curve in [EASE, EASE_IN, EASE_OUT, EASE_IN_OUT, EASE_OUT_QUINT] {
            assert_eq!((curve.at(0.), curve.at(1.)), (0., 1.));
            let steps: Vec<f32> = (0..=20).map(|step| curve.at(step as f32 / 20.)).collect();
            assert!(steps.windows(2).all(|pair| pair[0] <= pair[1]));
        }
        assert!((EASE.at(0.5) - 0.8024).abs() < 0.001);
        assert!((EASE_IN_OUT.at(0.5) - 0.5).abs() < 0.001);
        assert!((0..20).any(|step| EASE_OUT_BACK.at(step as f32 / 20.) > 1.));
        let delayed = Motion::new(200, EASE_IN).after(300);
        assert_eq!(delayed.at(Duration::from_millis(300)), 0.);
        assert_eq!(delayed.at(delayed.total()), 1.);
    }

    const LINEAR: Curve = Curve(0., 0., 1., 1.);

    struct Host {
        target: f32,
        shown: Option<&'static str>,
        values: Rc<RefCell<Vec<f32>>>,
        phase: Rc<RefCell<Option<(String, Phase)>>>,
    }

    impl Render for Host {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            use gpui::ParentElement;
            let (values, phase) = (self.values.clone(), self.phase.clone());
            *phase.borrow_mut() = None;
            let name = Rc::new(RefCell::new(self.shown.unwrap_or_default().to_owned()));
            let ghost = name.clone();
            let hundred = Duration::from_millis(100);
            div()
                .child(follow(
                    "value",
                    0.,
                    self.target,
                    Motion::new(100, LINEAR),
                    move |value| {
                        values.borrow_mut().push(value);
                        div()
                    },
                ))
                .child(presence(
                    "presence",
                    self.shown.map(|text| (text, div().into_any_element())),
                    hundred,
                    hundred,
                    move |text| {
                        *ghost.borrow_mut() = format!("{text} ghost");
                        div().into_any_element()
                    },
                    move |element, now| {
                        *phase.borrow_mut() = Some((name.borrow().clone(), now));
                        element
                    },
                ))
        }
    }

    #[gpui::test]
    fn values_follow_and_content_leaves(cx: &mut TestAppContext) {
        let values = Rc::new(RefCell::new(Vec::new()));
        let phase = Rc::new(RefCell::new(None));
        let (seen, stage) = (values.clone(), phase.clone());
        let window = cx.open_window(size(px(100.), px(100.)), move |_, _| Host {
            target: 0.,
            shown: None,
            values: seen,
            phase: stage,
        });
        cx.run_until_parked();
        let last = || *values.borrow().last().unwrap();
        // Moves the clock on and draws a frame, returning whether one was asked for.
        let pass = |cx: &mut TestAppContext, millis: u64| {
            cx.executor().advance_clock(Duration::from_millis(millis));
            let asked = window
                .update(cx, |_, window, cx| window.simulate_next_frame(cx))
                .unwrap();
            cx.run_until_parked();
            asked > 0
        };
        let set = |cx: &mut TestAppContext, target: f32, shown: Option<&'static str>| {
            window
                .update(cx, |host, _, cx| {
                    (host.target, host.shown) = (target, shown);
                    cx.notify();
                })
                .unwrap();
            cx.run_until_parked();
        };
        assert_eq!((last(), phase.borrow().clone()), (0., None));

        set(cx, 1., Some("note"));
        assert!(pass(cx, 50));
        assert!((last() - 0.5).abs() < 0.01);
        let entering = Phase::Entering(Duration::from_millis(50));
        assert_eq!(phase.borrow().clone(), Some(("note".into(), entering)));

        // A new target starts from where the value is, not from its last target.
        set(cx, 0., Some("note"));
        assert!((last() - 0.5).abs() < 0.01);
        assert!(pass(cx, 100));
        assert_eq!(last(), 0.);
        assert!(!pass(cx, 100), "settled content asks for no more frames");

        // Gone content is shown as its ghost until the exit ends.
        set(cx, 0., None);
        assert!(pass(cx, 60));
        let leaving = Phase::Leaving(Duration::from_millis(60));
        assert_eq!(phase.borrow().clone(), Some(("note ghost".into(), leaving)));
        pass(cx, 60);
        assert_eq!(phase.borrow().clone(), None);

        // With reduced motion both arrive at once.
        cx.update(|cx| cx.set_reduce_motion(true));
        set(cx, 1., Some("still"));
        assert_eq!(last(), 1.);
        let done = Phase::Entering(Duration::from_millis(100));
        assert_eq!(phase.borrow().clone(), Some(("still".into(), done)));
        assert!(!pass(cx, 10));
        set(cx, 1., None);
        assert_eq!(phase.borrow().clone(), None);
    }
}
