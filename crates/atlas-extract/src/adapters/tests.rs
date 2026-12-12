use super::channel_types::{
    MsgType, chan_arg_from_ty, is_channel_recv, is_watch_receiver, msg_type_from_ty, parse_sig_type,
};
use super::http::{UrlKind, classify_url, join_path, route_matches, url_path};
use super::rpc::{camel, tonic_module};
use super::wait::period_label;
use crate::symbol::Symbol;

#[test]
fn urls_and_routes() {
    assert_eq!(url_path("{server}/v1/items").as_deref(), Some("/v1/items"));
    assert_eq!(
        url_path("http://127.0.0.1:3000/v1/items/{id}?x=1").as_deref(),
        Some("/v1/items/{id}")
    );
    assert_eq!(url_path("items/x"), None);
    assert!(route_matches("/v1/items/{id}", "/v1/items/{id}"));
    assert!(route_matches("/v1/items/:id", "/v1/items/42"));
    assert!(!route_matches("/v1/items", "/v1/items/{id}"));
    assert_eq!(join_path("/v1", "/items"), "/v1/items");
    assert_eq!(join_path("/v1", "/"), "/v1");
    assert_eq!(
        classify_url("https://api.github.com/repos/a/b?per_page=1"),
        Some(UrlKind::External("https://api.github.com/repos/a/b".into()))
    );
    assert_eq!(
        classify_url("https://api.github.com"),
        Some(UrlKind::External("https://api.github.com".into()))
    );
    assert_eq!(
        classify_url("http://127.0.0.1:3000/v1/items/{id}?x=1"),
        Some(UrlKind::Local("/v1/items/{id}".into()))
    );
    assert_eq!(
        classify_url("http://localhost:8080/api/health"),
        Some(UrlKind::Local("/api/health".into()))
    );
    assert_eq!(
        classify_url("http://[::1]:8080/api/health"),
        Some(UrlKind::Local("/api/health".into()))
    );
    assert_eq!(
        classify_url("http://{host}/v1/items"),
        Some(UrlKind::Local("/v1/items".into()))
    );
    assert_eq!(
        classify_url("{server}/v1/items"),
        Some(UrlKind::Local("/v1/items".into()))
    );
    assert_eq!(classify_url("See https://api.github.com/docs"), None);
}

#[test]
fn periods() {
    assert_eq!(period_label(600_000), "10분");
    assert_eq!(period_label(30_000), "30초");
    assert_eq!(period_label(90_000), "90초");
    assert_eq!(period_label(7_200_000), "2시간");
    assert_eq!(period_label(86_400_000), "1일");
    assert_eq!(period_label(500), "500ms");
}

#[test]
fn proto_names() {
    assert_eq!(camel("get_stock"), "GetStock");
    assert_eq!(camel("reserve"), "Reserve");
    let s = Symbol::parse(
            "rust-analyzer cargo svc-proto 0.1.0 inventory/inventory_client/impl#[`InventoryClient<T>`]get_stock().",
        )
        .expect("symbol");
    assert_eq!(tonic_module(&s, "_client"), Some("inventory"));
    assert_eq!(tonic_module(&s, "_server"), None);
}

#[test]
fn channel_signatures_and_watch_receiver() {
    let rx_sym = "rust-analyzer cargo tokio 1.53.3 sync/watch/impl#[`Receiver<T>`]changed().";
    let rx_parsed = Symbol::parse(rx_sym).expect("rx sym");
    assert!(is_watch_receiver(rx_sym, &rx_parsed));
    assert!(is_channel_recv(rx_sym, &rx_parsed, "changed"));
    assert!(is_channel_recv(rx_sym, &rx_parsed, "wait_for"));
    assert!(is_channel_recv(rx_sym, &rx_parsed, "borrow"));
    assert!(is_channel_recv(rx_sym, &rx_parsed, "borrow_and_update"));

    let tx_sym = "rust-analyzer cargo tokio 1.53.3 sync/watch/impl#[`Sender<T>`]borrow().";
    let tx_parsed = Symbol::parse(tx_sym).expect("tx sym");
    assert!(!is_watch_receiver(tx_sym, &tx_parsed));
    assert!(!is_channel_recv(tx_sym, &tx_parsed, "borrow"));

    let cell_sym = "rust-analyzer cargo core 1.99.1 cell/impl#[`RefCell<T>`]borrow().";
    let cell_parsed = Symbol::parse(cell_sym).expect("cell sym");
    assert!(!is_channel_recv(cell_sym, &cell_parsed, "borrow"));

    let ty = parse_sig_type("let mut events_rx: UnboundedReceiver<CoreEvent>").expect("sig");
    assert_eq!(
        chan_arg_from_ty(&ty).and_then(msg_type_from_ty),
        Some(MsgType::Named {
            name: "CoreEvent".into(),
            symbol: None,
            field_sym: None,
        })
    );
    let field = parse_sig_type("rx: mpsc::UnboundedReceiver<ReaderMsg>").expect("field");
    assert_eq!(
        chan_arg_from_ty(&field).and_then(msg_type_from_ty),
        Some(MsgType::Named {
            name: "ReaderMsg".into(),
            symbol: None,
            field_sym: None,
        })
    );
    let unit = parse_sig_type("shutdown_rx: broadcast::Receiver<()>").expect("unit");
    assert_eq!(
        chan_arg_from_ty(&unit).and_then(msg_type_from_ty),
        Some(MsgType::Signal)
    );
    let prim = parse_sig_type("cancel: &mut watch::Receiver<bool>").expect("prim");
    assert_eq!(chan_arg_from_ty(&prim).and_then(msg_type_from_ty), None);
    let local = parse_sig_type("target: FocusTarget").expect("local");
    assert_eq!(
        msg_type_from_ty(&local),
        Some(MsgType::Named {
            name: "FocusTarget".into(),
            symbol: None,
            field_sym: None,
        })
    );
}
