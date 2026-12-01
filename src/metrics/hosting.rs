//! The hosting service's route: which account the token is routed to and
//! whether its runtime answers (see `crate::hosting`).

use super::{Ctx, Metric, MetricMeta, Options, Reading};
use crate::hosting::RouteState;
use crate::style::{Category, IconKey, Role, Severity};
use crate::widgets::WidgetKind;

pub(super) fn metrics() -> Vec<Metric> {
    vec![Metric {
        meta: MetricMeta {
            id: "hosting.route",
            category: Category::System,
            name: "Hosting route",
            summary: "The account the hosting service routes this token to; flags a stopped runtime, a missing route or a refused token",
            icon: IconKey::Hosting,
            widget: WidgetKind::Text,
            templates: [
                "{account}[ · {state}]",
                "{account}[ · {state}]",
                "{account}",
            ],
            fields: &["account", "environment", "device", "state"],
            levels: &[],
            min_cc: None,
            needs_mod: false,
            options: &[],
            stateful: true,
            priority: 2,
        },
        compute: route,
    }]
}

fn route(ctx: &Ctx, _: &Options) -> Option<Reading> {
    let view = ctx.state.hosting.as_ref()?;
    let state = view.route_state()?;
    let route = view.route();
    let field = |get: fn(&crate::hosting::Route) -> Option<&String>| {
        route.and_then(get).cloned().unwrap_or_default()
    };
    let account = field(|r| r.account_id.as_ref());
    let environment = field(|r| r.environment_id.as_ref());
    let mut r = Reading::default()
        .set("environment", environment.clone())
        .set("device", field(|r| r.device_id.as_ref()));
    // Without a route there is no account to name: the state takes its place.
    let name = if !account.is_empty() {
        account
    } else {
        environment
    };
    let (severity, role) = match state {
        RouteState::Ready => (Severity::Normal, Role::Muted),
        RouteState::Stopped | RouteState::NoRoute | RouteState::Offline => {
            (Severity::Warn, Role::Bad)
        }
        RouteState::RuntimeDown | RouteState::TokenInvalid => (Severity::Crit, Role::Bad),
    };
    r = if name.is_empty() {
        r.set_role("account", state.label(), role)
    } else if state == RouteState::Ready {
        r.set("account", name)
    } else {
        r.set("account", name)
            .set_role("state", state.label(), role)
    };
    Some(r.severity(severity))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hosting::{Fetched, LimitsAnswer, LinkAnswer, Route, Runtime, View};
    use crate::input::Input;
    use crate::models::Registry;
    use crate::state::StateView;
    use crate::style::GlyphTier;
    use chrono::FixedOffset;
    use std::rc::Rc;

    fn reading(view: Option<View>) -> Option<Reading> {
        let input = Input::default();
        let reg = Registry::default();
        let state = StateView {
            hosting: view.map(Rc::new),
            ..StateView::default()
        };
        let ctx = Ctx::new(
            &input,
            &reg,
            0,
            FixedOffset::east_opt(0).unwrap(),
            GlyphTier::Unicode,
        )
        .with_state(state);
        route(&ctx, &Options::new())
    }

    fn routed(healthy: bool, error: Option<&str>) -> View {
        View {
            limits: Some(Fetched {
                limits: Some(LimitsAnswer {
                    route: Some(Route {
                        account_id: Some("acc-a".into()),
                        environment_id: Some("env-a".into()),
                        device_id: Some("d1".into()),
                    }),
                    limits: None,
                }),
                ..Fetched::default()
            }),
            link: Some(Fetched {
                link: Some(LinkAnswer {
                    runtime: Some(Runtime {
                        healthy,
                        error: error.map(Into::into),
                    }),
                    ..LinkAnswer::default()
                }),
                ..Fetched::default()
            }),
        }
    }

    #[test]
    fn names_the_account_and_flags_problems() {
        assert!(reading(None).is_none());
        let ready = reading(Some(routed(true, None))).unwrap();
        assert_eq!(ready.get("account").unwrap().text, "acc-a");
        assert!(ready.get("state").is_none());
        let stopped = reading(Some(routed(false, Some("environment_not_running")))).unwrap();
        assert_eq!(stopped.get("state").unwrap().text, "stopped");
        assert_eq!(stopped.severity, Some(Severity::Warn));
        let no_route = reading(Some(View {
            limits: Some(Fetched {
                error: Some("no_route".into()),
                ..Fetched::default()
            }),
            link: None,
        }))
        .unwrap();
        assert_eq!(no_route.get("account").unwrap().text, "no route");
        let refused = reading(Some(View {
            limits: Some(Fetched {
                error: Some("token".into()),
                ..Fetched::default()
            }),
            link: None,
        }))
        .unwrap();
        assert_eq!(
            (
                refused.get("account").unwrap().text.as_str(),
                refused.severity
            ),
            ("token invalid", Some(Severity::Crit))
        );
        // A service without the hosting endpoints draws nothing.
        assert!(
            reading(Some(View {
                limits: Some(Fetched {
                    error: Some("unsupported".into()),
                    ..Fetched::default()
                }),
                link: None
            }))
            .is_none()
        );
    }
}
