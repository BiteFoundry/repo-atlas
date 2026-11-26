# 10-2 엣지 표본 확인

감시 대상 넷(mdbook, rust-playground, tokio-console, rustypaste)의 고정 커밋에서 뽑은 엣지를 대상 저장소의 코드와 하나씩 맞춰 본 기록이다. 확인한 사람은 10-2 작업자(Claude) 혼자다. 데이터는 이 작업 마지막 바이너리(`repo-atlas build`, 툴체인 1.99.1)로 만든 것이고 엣지는 모두 1575개다.

## 1. 고른 방법

- `node scripts/watch.mjs --reuse --edge-sample`이 표본을 `<out>/edge-sample.json`에 씀(BUILD-GUIDE 6장). 같은 데이터면 늘 같은 표본이 나옴
- 무작위 표본(U): 네 대상의 엣지를 대상 순서(targets.json)와 데이터 순서대로 한 줄로 놓고, mulberry32(seed 20261125)로 Fisher-Yates 섞기를 한 뒤 앞 50개
- 층화 표본(S): 대상과 종류마다 따로 섞어 call 8, dyn 4, mw 4개, spawn과 chan과 net은 전부. seed는 `FNV-1a("<대상>/<종류>") ^ 20261125`. 무작위 표본에는 call이 40개라 dyn, spawn, chan, net, mw를 고루 보려고 둠
- 두 표본에 함께 든 엣지는 2개(U21과 S30, U41과 S44). 서로 다른 엣지는 107개

## 2. 판정 기준

엣지마다 부르는 함수의 본문에서 불리는 함수 이름이 나오는 줄을 표본 파일에 붙여 두고, 그 줄과 둘레 코드, 불리는 함수의 정의를 읽었다.

- call: 그 자리의 호출(또는 값으로 넘긴 함수, 속성 매크로가 부르게 한 함수)이 그 함수로 풀리는가. 조건 라벨(`cond`)이 있으면 호출을 감싼 가장 안쪽 분기와 같은가
- spawn: 그 호출이 spawn 인자(클로저, async 블록) 안에 있는가
- chan: 보내는 쪽과 받는 쪽이 같은 채널 값을 쓰는가
- net: 생성된 gRPC 클라이언트 메서드와 서버 구현이 같은 RPC인가
- mw: 핸들러가 등록된 라우터나 scope를 그 미들웨어가 감싸는가
- dyn: 그 자리의 trait 호출이 그 구현으로 바로 가는 값이 저장소 안에서 실제로 넘어오는가(또는 공개 API라 넘어올 수 있는가)
- 판정은 셋이다. "맞음"은 위 조건을 채움. "틀림"은 그 자리에서 그 함수가 불릴 수 없음. "건너뜀"은 그 함수가 불리기는 하지만 `impl<T: Tr> Tr for &T`나 `for Arc<T>` 같은 전달용 구현을 한 번 거쳐서만 닿는 dyn 엣지다. 그래프에는 그 전달용 구현으로 가는 엣지도 따로 있다

## 3. 결과

| 표본 | 엣지 | 맞음 | 건너뜀 | 틀림 | 맞음 / 전체 | 맞음 / (맞음 + 틀림) |
|---|---|---|---|---|---|---|
| 무작위 U | 50 | 47 | 2 | 1 | 94.0% | 97.9% |
| 층화 S | 59 | 56 | 1 | 2 | 94.9% | 96.6% |
| 둘을 합친 서로 다른 엣지 | 107 | 101 | 3 | 3 | 94.4% | 97.1% |

- 건너뜀을 틀림으로 세면 무작위 표본은 94.0%로 목표 95%에 엣지 하나가 모자람. 건너뜀을 빼고 세면 97.9%, 맞음으로 세면 98.0%
- 서로 다른 엣지 107개 중 `conf`가 없는 엣지(call, spawn, chan, mw) 85개는 모두 맞음. inferred인 net 2개도 맞음. 틀림과 건너뜀 6개는 모두 `conf: "inferred"`인 dyn 엣지
- dyn만 보면 두 표본 20개 중 맞음 14, 건너뜀 3, 틀림 3

종류별(무작위 U):

| 종류 | 엣지 | 맞음 | 건너뜀 | 틀림 |
|---|---|---|---|---|
| dyn | 8 | 5 | 2 | 1 |
| call | 40 | 40 | 0 | 0 |
| net | 1 | 1 | 0 | 0 |
| mw | 1 | 1 | 0 | 0 |

종류별(층화 S):

| 종류 | 엣지 | 맞음 | 건너뜀 | 틀림 |
|---|---|---|---|---|
| call | 32 | 32 | 0 | 0 |
| dyn | 12 | 9 | 1 | 2 |
| spawn | 8 | 8 | 0 | 0 |
| chan | 1 | 1 | 0 | 0 |
| net | 2 | 2 | 0 | 0 |
| mw | 4 | 4 | 0 | 0 |

대상별(두 표본 합, 중복 포함):

| 대상 | 엣지 | 맞음 | 건너뜀 | 틀림 |
|---|---|---|---|---|
| mdbook | 39 | 39 | 0 | 0 |
| rust-playground | 19 | 17 | 2 | 0 |
| tokio-console | 35 | 31 | 1 | 3 |
| rustypaste | 16 | 16 | 0 | 0 |

## 4. 틀림과 건너뜀의 원인

dyn 규칙은 trait 메서드 호출을 그 trait의 구현마다 잇는다(BUILD-GUIDE 2.1). 부르는 쪽의 타입 인자가 실제로 무엇이 되는지는 보지 않는다. 그래서 일반화 함수 안의 호출에서 넓게 잇는다.

- U33, S38, S40(틀림): tokio-console `console-subscriber`의 `IdData<T>`와 `Arc<T>` 전달용 구현. T가 되는 타입은 프로그램 안에서 정해져 있지만(aggregator/mod.rs의 필드 타입) 규칙은 같은 trait을 구현한 모든 타입으로 이음
- U5, U16, S23(건너뜀): `&T`, `Arc<T>` 전달용 구현이 있는 trait. 바로 불리는 것은 전달용 구현이고 그 안에서 다시 dyn 엣지가 구체 구현으로 감
- 고치려면 일반화 함수의 타입 인자를 부르는 곳에서 따라가야 함. 싸게 고칠 수 있는 버그가 아니라 이번에는 고치지 않음(10-2.md 6장)

표본 확인과 진입점 대조 중에 찾아서 고친 것(고친 뒤 데이터로 표본을 다시 뽑음):

- mw 엣지 22개가 틀렸음. `layer(Extension(config.github_token()))`(rust-playground), `wrap(ContentLengthLimiter::new(n))`(rustypaste)처럼 미들웨어 인자 안에서 부른 함수를 미들웨어로 셌음. 값으로 넘긴 함수만 미들웨어로 세게 고침. 부른 함수는 call 엣지로 남음(S16)
- mdbook의 dyn 엣지 10개가 그 프로그램에 들어갈 수 없는 구현(guide-helper, mdbook-remove-emphasis는 mdbook-driver에 의존하는 다른 실행 파일)으로 이어졌음. 두 crate를 함께 담는 패키지가 없으면 잇지 않게 고침
- mdbook `mdbook/tests.rs`(`#[cfg(test)] mod tests;`로 둔 시험 모듈)의 BoolPreprocessor 구현 3개가 그래프 함수였고 dyn 엣지 5개가 그리로 갔음. 다른 파일에 둔 시험 모듈도 시험 코드로 보게 고침

## 5. 무작위 표본 U

자리는 대상 저장소 안의 경로와 줄(1부터)이다. 함수 이름은 맨 앞 crate 이름을 뺐다.

| # | 대상 | 종류 | 엣지 | 자리 | 판정 | 이유 |
|---|---|---|---|---|---|---|
| U1 | tokio-console | dyn | `warnings::Linter<T>::summary` → `warnings::<LostWaker as Warn<Task>>::summary` | tokio-console/src/warnings.rs:101 | 맞음 | `self.0.summary()`, `Arc<dyn Warn<T>>`. LostWaker가 Warn<Task> 구현 |
| U2 | mdbook | call | `cmd::watch::execute` → `cmd::command_prelude::set_dest_dir` | src/cmd/watch.rs:42 | 맞음 | `set_dest_dir(args, book)` |
| U3 | mdbook | call | `get_last_link` → `SummaryItem::maybe_link_mut` | crates/mdbook-summary/src/lib.rs:621 | 맞음 | `item.maybe_link_mut()` |
| U4 | mdbook | call | `html_handlebars::search::create_files` → `html_handlebars::static_files::StaticFiles::add_builtin` | crates/mdbook-html/src/html_handlebars/search.rs:62 | 맞음 | `if search_config.copy_js` 안의 `static_files.add_builtin(…)` |
| U5 | rust-playground | dyn | `server_axum::Outcome::from_success` → `server_axum::<coordinator::ClippyResponse as IsSuccess>::is_success` | src/server_axum.rs:426 | 건너뜀 | `other.is_success()`. from_success에 오는 값은 `&WithOutput<…>`(server_axum.rs:462)와 `&ExecuteResponse`(websocket.rs:878)라 이 자리가 바로 부르는 것은 `&T` 구현. ClippyResponse 구현은 `&T`, `WithOutput<T>` 구현을 거쳐 닿음 |
| U6 | tokio-console | call | `view::tasks::<TasksTable as TableList<12>>::render` → `view::Width::update_str` | tokio-console/src/view/tasks.rs:125 | 맞음 | `id_width.update_str(…)` |
| U7 | mdbook | call | `config::Config::update_from_env` → `config::Config::set` | crates/mdbook-core/src/config.rs:173 | 맞음 | `self.set(key, parsed_value)?` |
| U8 | tokio-console | call | `state::tasks::TasksState::update_tasks` → `state::store::Store<T>::updated` | tokio-console/src/state/tasks.rs:282 | 맞음 | `self.tasks.updated(stats_update)`(Store<T>) |
| U9 | mdbook | call | `builtin_preprocessors::links::parse_quoted_or_plain` → `builtin_preprocessors::links::parse_quoted_path` | crates/mdbook-driver/src/builtin_preprocessors/links.rs:311 | 맞음 | `if let Some(quoted) = trimmed.strip_prefix('"')` 안의 `parse_quoted_path(quoted)` |
| U10 | mdbook | call | `cmd::init::execute` → `mdbook::MDBook::init` | src/cmd/init.rs:34 | 맞음 | `MDBook::init(&book_dir)` |
| U11 | tokio-console | call | `main` → `conn::Connection::next_message` | tokio-console/src/main.rs:127 | 맞음 | `tokio::select!` 안의 `conn.next_message()` |
| U12 | tokio-console | call | `view::resources::<ResourcesTable as TableList<9>>::render` → `view::controls::Controls::height` | tokio-console/src/view/resources.rs:176 | 맞음 | `controls.height()`(153줄의 `.height(1)`은 다른 타입) |
| U13 | tokio-console | call | `aggregator::id_data::<IdData<T> as Default>::default` → `aggregator::shrink::ShrinkMap<K, V>::new` | console-subscriber/src/aggregator/id_data.rs:21 | 맞음 | `ShrinkMap::<Id, T>::new()` |
| U14 | tokio-console | call | `view::table::TableListState<T, N>::key_input` → `view::table::TableListState<T, N>::scroll_to_first` | tokio-console/src/view/table.rs:94 | 맞음 | `Char('g') if …` 분기의 `self.scroll_to_first()` |
| U15 | mdbook | call | `config::BookConfig::realized_text_direction` → `config::TextDirection::from_lang_code` | crates/mdbook-core/src/config.rs:389 | 맞음 | `if let Some(direction) = self.text_direction {…} else {…}`의 else 쪽 |
| U16 | tokio-console | dyn | `aggregator::id_data::IdData<T>::drop_closed` → `stats::<AsyncOpStats as DroppedAt>::dropped_at` | console-subscriber/src/aggregator/id_data.rs:104 | 건너뜀 | `stats.dropped_at()`의 stats는 `Arc<AsyncOpStats>` 같은 R. 바로 부르는 것은 `impl DroppedAt for Arc<T>`(stats.rs:595)이고 AsyncOpStats 구현은 그것을 거쳐 닿음 |
| U17 | mdbook | call | `…l_handlebars::helpers::resources::<ResourceHelper as HelperDef>::call` → `utils::fs::path_to_root` | crates/mdbook-html/src/html_handlebars/helpers/resources.rs:39 | 맞음 | `utils::fs::path_to_root(&base_path)` |
| U18 | tokio-console | call | `aggregator::Aggregator::run` → `aggregator::Aggregator::cleanup_closed` | console-subscriber/src/aggregator/mod.rs:264 | 맞음 | `self.cleanup_closed()` |
| U19 | rust-playground | call | `request_database::Database::task` → `request_database::Database::end_request` | src/request_database.rs:112 | 맞음 | `Message::EndRequest { id, how, tx } =>` 분기의 `self.end_request(id, how)` |
| U20 | mdbook | call | `…ee::MarkdownTreeBuilder<'opts, 'event, EventIter>::footnote_reference` → `html::tree::MarkdownTreeBuilder<'opts, 'event, EventIter>::pop` | crates/mdbook-html/src/html/tree.rs:869 | 맞음 | `self.pop()` |
| U21 | tokio-console | call | `main` → `view::styles::Styles::error_init` | tokio-console/src/main.rs:35 | 맞음 | `styles.error_init(&args)?` |
| U22 | mdbook | dyn | `mdbook::MDBook::with_preprocessor` → `builtin_preprocessors::links::<LinkPreprocessor as Preprocessor>::name` | crates/mdbook-driver/src/mdbook.rs:224 | 맞음 | `preprocessor.name()`, `with_preprocessor<P: Preprocessor>`. 저장소 안에서 부르는 곳은 통합 시험뿐이지만 공개 API라 LinkPreprocessor(공개 타입)를 넘길 수 있음 |
| U23 | mdbook | call | `process` → `tidy` | crates/mdbook-compare/src/main.rs:69 | 맞음 | `if path.extension().is_some_and(\|ext\| ext == "html")` 안의 `tidy(&path)` |
| U24 | mdbook | call | `…tree::MarkdownTreeBuilder<'opts, 'event, EventIter>::add_header_links` → `html::tree::text_in_node` | crates/mdbook-html/src/html/tree.rs:963 | 맞음 | `if let Some(id) = el.attr("id") {…} else {…}`의 else 쪽 `text_in_node(node_ref, &mut id)` |
| U25 | mdbook | call | `book::Book::chapters` → `book::Book::iter` | crates/mdbook-core/src/book.rs:51 | 맞음 | `self.iter()` |
| U26 | tokio-console | call | `state::tasks::Task::self_wake_percent` → `state::tasks::Task::self_wakes` | tokio-console/src/state/tasks.rs:496 | 맞음 | `self.self_wakes()` |
| U27 | tokio-console | call | `aggregator::shrink::Shrink::try_shrink_map` → `aggregator::shrink::Shrink::should_shrink` | console-subscriber/src/aggregator/shrink.rs:157 | 맞음 | `self.should_shrink::<(K, V)>(…)` |
| U28 | mdbook | call | `changelog::changelog` → `changelog::get_prs` | crates/xtask/src/changelog.rs:20 | 맞음 | `get_prs(&previous)?` |
| U29 | mdbook | call | `html::print::make_root_id_map` → `html::tree::Element::insert_attr` | crates/mdbook-html/src/html/print.rs:108 | 맞음 | `if !h1_found` 안의 `h1.insert_attr("id", …)` |
| U30 | tokio-console | call | `view::resource::ResourceView::new` → `view::table::<TableListState<T, N> as Default>::default` | tokio-console/src/view/resource.rs:32 | 맞음 | `TableListState::<AsyncOpsTable, 9>::default()` |
| U31 | tokio-console | call | `config::Config::gen_config_file` → `config::<Config as Default>::default` | tokio-console/src/config.rs:448 | 맞음 | `Self::default()` |
| U32 | rust-playground | dyn | `server_axum::with_coordinator` → `…s::<coordinator::MacroExpansionRequest as HasLabelsCore>::labels_core` | src/server_axum.rs:452 | 맞음 | `req.labels_core()`, macro_expansion 핸들러가 MacroExpansionRequest로 with_coordinator를 부름 |
| U33 | tokio-console | dyn | `stats::<Arc<T> as Unsent>::take_unsent` → `aggregator::<Task as Unsent>::take_unsent` | console-subscriber/src/stats.rs:603 | 틀림 | `impl Unsent for Arc<T>`의 `T::take_unsent(self)`. Arc에 싸이는 것은 TaskStats, ResourceStats, AsyncOpStats뿐(aggregator/mod.rs:75, 81, 87). aggregator의 Task는 Arc로 쓰이지 않아 닿지 않음 |
| U34 | mdbook | call | `test_all` → `doc` | crates/xtask/src/main.rs:62 | 맞음 | `doc()?` |
| U35 | tokio-console | dyn | `view::View::render` → `view::resource::<ResourceView as HelpText>::render_help_content` | tokio-console/src/view/mod.rs:252 | 맞음 | `help_text.render_help_content(…)`, `&dyn HelpText`. 자원 화면이면 ResourceView |
| U36 | mdbook | call | `html_handlebars::helpers::toc::<RenderToc as HelperDef>::call` → `utils::<Path as ToUrlPath>::to_url_path` | crates/mdbook-html/src/html_handlebars/helpers/toc.rs:120 | 맞음 | `Path::new(path).with_extension("html").to_url_path()`. 조건 라벨도 그 arm |
| U37 | mdbook | call | `builtin_preprocessors::links::parse_range_or_anchor` → `…iltin_preprocessors::links::<LineRange as From<RangeTo<usize>>>::from` | crates/mdbook-driver/src/builtin_preprocessors/links.rs:260 | 맞음 | `(None, Some(Ok(end))) => … LineRange::from(..end)`, RangeTo |
| U38 | mdbook | call | `html::tree::MarkdownTreeBuilder<'opts, 'event, EventIter>::build` → `…e::MarkdownTreeBuilder<'opts, 'event, EventIter>::convert_fontawesome` | crates/mdbook-html/src/html/tree.rs:230 | 맞음 | `builder.convert_fontawesome()` |
| U39 | mdbook | call | `cmd::watch::poller::Watcher::set_roots` → `mdbook::MDBook::source_dir` | src/cmd/watch/poller.rs:126 | 맞음 | `book.source_dir()` |
| U40 | mdbook | call | `SummaryParser<'a>::parse_parts` → `SummaryParser<'a>::next_event` | crates/mdbook-summary/src/lib.rs:341 | 맞음 | `self.next_event()` |
| U41 | tokio-console | net | `conn::Connection::connect` → `<Server as Instrument>::watch_updates` | tokio-console/src/conn.rs:164 | 맞음 | 층화 표본 44와 같음 |
| U42 | mdbook | call | `main` → `changelog::changelog` | crates/xtask/src/main.rs:29 | 맞음 | `commands!` 매크로 안 `"changelog" => changelog::changelog`. 함수 값을 표에 넣고 `cmd_fn()`로 부름 |
| U43 | mdbook | call | `html_handlebars::hbs_renderer::HtmlHandlebars::emit_redirect` → `utils::fs::write` | crates/mdbook-html/src/html_handlebars/hbs_renderer.rs:305 | 맞음 | `fs::write(original, rendered)?`, fs는 mdbook_core::utils::fs |
| U44 | tokio-console | call | `view::table::TableListState<T, N>::key_input` → `view::table::TableListState<T, N>::scroll_next` | tokio-console/src/view/table.rs:90 | 맞음 | `Down \| Char('j') => self.scroll_next()` |
| U45 | mdbook | dyn | `mdbook::MDBook::preprocess_book` → `…iltin_preprocessors::index::<IndexPreprocessor as Preprocessor>::name` | crates/mdbook-driver/src/mdbook.rs:182 | 맞음 | `if preprocessor_should_run(…)?` 안의 `preprocessor.name()`, `Box<dyn Preprocessor>`. IndexPreprocessor는 기본 전처리기 |
| U46 | rust-playground | call | `server_axum::with_coordinator` → `metrics::record_metric` | src/server_axum.rs:470 | 맞음 | `record_metric(WebReq::ENDPOINT, labels_core, outcome, elapsed)` |
| U47 | rustypaste | mw | `server::index` → `auth::extract_tokens` | src/server.rs:618 | 맞음 | 층화 표본 56과 같은 wrap |
| U48 | rust-playground | call | `request_database::Database::initialize_memory` → `request_database::Database::new_memory` | src/request_database.rs:44 | 맞음 | `Self::new_memory()?` |
| U49 | mdbook | call | `html_handlebars::search::index_chapter` → `html::tree::Element::heading_level` | crates/mdbook-html/src/html_handlebars/search.rs:126 | 맞음 | `Node::Element(el) =>` 분기의 `el.heading_level()` |
| U50 | tokio-console | call | `state::resources::ResourcesState::update_resources` → `state::store::Store<T>::get_by_span` | tokio-console/src/state/resources.rs:165 | 맞음 | `self.resources.get_by_span(parent_id)?` |

## 6. 층화 표본 S

| # | 대상 | 종류 | 엣지 | 자리 | 판정 | 이유 |
|---|---|---|---|---|---|---|
| S1 | mdbook | call | `mdbook::determine_preprocessors` → `builtin_preprocessors::index::IndexPreprocessor::new` | crates/mdbook-driver/src/mdbook.rs:514 | 맞음 | `"index" => Box::new(IndexPreprocessor::new())`. 조건 라벨도 그 match arm |
| S2 | mdbook | call | `main` → `cmd::serve::execute` | src/main.rs:31 | 맞음 | `Some(("serve", sub_matches)) => cmd::serve::execute(sub_matches)` |
| S3 | mdbook | call | `mdbook::MDBook::load` → `config::<Config as Default>::default` | crates/mdbook-driver/src/mdbook.rs:56 | 맞음 | `if config_location.exists() {…} else { Config::default() }`의 else 쪽. 라벨 "아님"이 맞음 |
| S4 | mdbook | call | `html_handlebars::hbs_renderer::<HtmlHandlebars as Renderer>::render` → `utils::fs::remove_dir_content` | crates/mdbook-html/src/html_handlebars/hbs_renderer.rs:338 | 맞음 | `if destination.exists()` 안에서 `fs::remove_dir_content(destination)` |
| S5 | mdbook | call | `handle_preprocessing` → `parse_input` | guide/guide-helper/src/lib.rs:12 | 맞음 | `mdbook_preprocessor::parse_input(io::stdin())` |
| S6 | mdbook | call | `cmd::watch::make_subcommand` → `cmd::command_prelude::CommandExt::arg_dest_dir` | src/cmd/watch.rs:15 | 맞음 | `.arg_dest_dir()`는 trait CommandExt의 기본 메서드. 구현이 따로 없어 기본 본문이 불림 |
| S7 | mdbook | call | `html::print::make_root_id_map` → `utils::id_from_content` | crates/mdbook-html/src/html/print.rs:106 | 맞음 | `if !h1_found` 안에서 `id_from_content(&chapter.name)` |
| S8 | mdbook | call | `utils::fs::copy_files_except_ignored` → `utils::fs::copy` | crates/mdbook-core/src/utils/fs.rs:176 | 맞음 | `else if metadata.is_file()` 안에서 `copy(&entry, &target_file_path)` |
| S9 | mdbook | dyn | `mdbook::MDBook::execute_build_process` → `html_handlebars::hbs_renderer::<HtmlHandlebars as Renderer>::name` | crates/mdbook-driver/src/mdbook.rs:193 | 맞음 | `renderer: &dyn Renderer`의 `renderer.name()`. 기본 렌더러 HtmlHandlebars가 여기로 옴 |
| S10 | mdbook | dyn | `mdbook::preprocessor_should_run` → `…in_renderers::markdown_renderer::<MarkdownRenderer as Renderer>::name` | crates/mdbook-driver/src/mdbook.rs:561 | 맞음 | `renderer.name()`. MarkdownRenderer도 렌더러 목록에 들어올 수 있음 |
| S11 | mdbook | dyn | `mdbook::preprocessor_should_run` → `html_handlebars::hbs_renderer::<HtmlHandlebars as Renderer>::name` | crates/mdbook-driver/src/mdbook.rs:561 | 맞음 | 위와 같은 호출, HtmlHandlebars 구현 |
| S12 | mdbook | dyn | `mdbook::MDBook::preprocess_book` → `mdbook::<TestRenderer as Renderer>::name` | crates/mdbook-driver/src/mdbook.rs:177 | 맞음 | `renderer.name()`. MDBook::test가 함수 안에 만든 TestRenderer를 `self.preprocess_book(&TestRenderer)`(267줄)로 넘김 |
| S13 | mdbook | spawn | `cmd::serve::execute` → `cmd::serve::serve` | src/cmd/serve.rs:121 | 맞음 | `std::thread::spawn(move \|\| { serve(…) })` |
| S14 | mdbook | chan | `cmd::serve::execute` → `cmd::serve::websocket_connection` | src/cmd/serve.rs:135 | 맞음 | execute 안 클로저의 `tx.send(Message::text("reload"))`(broadcast). websocket_connection이 `reload_tx.subscribe()`의 `rx.recv()`로 받음 |
| S15 | rust-playground | call | `…ion_impls::<ExecuteRequest as TryFrom<api::ExecuteRequest>>::try_from` → `server_axum::api_orchestrator_integration_impls::parse_mode` | src/server_axum.rs:1187 | 맞음 | `mode: parse_mode(&mode)?` |
| S16 | rust-playground | call | `server_axum::serve` → `Config::github_token` | src/server_axum.rs:115 | 맞음 | `.layer(Extension(config.github_token()))`. 라우터를 만들 때 한 번 부름(고친 뒤 mw가 아니라 call) |
| S17 | rust-playground | call | `…ation_impls::<ClippyRequest as TryFrom<api::ClippyRequest>>::try_from` → `server_axum::api_orchestrator_integration_impls::parse_crate_type` | src/server_axum.rs:1306 | 맞음 | `crate_type: parse_crate_type(&crate_type)?` |
| S18 | rust-playground | call | `server_axum::meta_crates` → `metrics::track_metric_no_request_async` | src/server_axum.rs:491 | 맞음 | `track_metric_no_request_async(Endpoint::MetaCrates, \|\| tx.get())` |
| S19 | rust-playground | call | `Config::metrics_token` → `MetricsToken::new` | src/main.rs:205 | 맞음 | `.map(MetricsToken::new)`. 함수를 값으로 넘겨 map이 부름 |
| S20 | rust-playground | call | `metrics::record_metric_complete` → `metrics::Labels::as_values` | src/metrics.rs:414 | 맞음 | `labels.as_values()` |
| S21 | rust-playground | call | `gist::create_future` → `gist::<SerializedMeta as From<V1>>::from` | src/gist.rs:141 | 맞음 | `SerializedMeta::from(meta)`, meta는 `current_meta()`의 `CurrentMeta = V1` |
| S22 | rust-playground | call | `main` → `server_axum::serve` | src/main.rs:47 | 맞음 | `server_axum::serve(config)` |
| S23 | rust-playground | dyn | `server_axum::<&T as IsSuccess>::is_success` → `server_axum::<coordinator::MiriResponse as IsSuccess>::is_success` | src/server_axum.rs:375 | 건너뜀 | `impl IsSuccess for &T`의 `T::is_success(self)`. &T 구현이 쓰이는 곳은 with_coordinator의 `from_success(v)`(v는 `&WithOutput<…>`)와 websocket.rs:878의 `from_success(&status)`(ExecuteResponse)뿐. MiriResponse 구현은 `WithOutput<T>` 구현(`self.response.is_success()`)을 거쳐서만 닿음 |
| S24 | rust-playground | dyn | `server_axum::with_coordinator` → `metrics::<coordinator::FormatRequest as HasLabelsCore>::labels_core` | src/server_axum.rs:452 | 맞음 | `req.labels_core()`, format 핸들러가 FormatRequest로 with_coordinator를 부름(280줄) |
| S25 | rust-playground | dyn | `server_axum::<coordinator::WithOutput<T> as IsSuccess>::is_success` → `server_axum::<coordinator::FormatResponse as IsSuccess>::is_success` | src/server_axum.rs:384 | 맞음 | `self.response.is_success()`. coordinator의 format이 `WithOutput<FormatResponse>`를 돌려줌 |
| S26 | rust-playground | dyn | `server_axum::<coordinator::WithOutput<T> as IsSuccess>::is_success` → `server_axum::<coordinator::ClippyResponse as IsSuccess>::is_success` | src/server_axum.rs:384 | 맞음 | 위와 같음, clippy가 `WithOutput<ClippyResponse>` |
| S27 | rust-playground | spawn | `request_database::Database::spawn` → `request_database::Database::task` | src/request_database.rs:93 | 맞음 | `task::spawn_blocking(\|\| self.task(rx))` |
| S28 | rust-playground | spawn | `request_database::<EndGuardInner as Drop>::drop` → `request_database::Handle::attempt_end_request` | src/request_database.rs:256 | 맞음 | `if let Some(handle) = handle.take()` 안의 `h.spawn(async move { handle.attempt_end_request(id, how).await })`(tokio runtime Handle) |
| S29 | tokio-console | call | `view::async_ops::<AsyncOpsTable as TableList<9>>::render` → `state::async_ops::AsyncOp::formatted_attributes` | tokio-console/src/view/async_ops.rs:149 | 맞음 | `.formatted_attributes()` |
| S30 | tokio-console | call | `main` → `view::styles::Styles::error_init` | tokio-console/src/main.rs:35 | 맞음 | `styles.error_init(&args)?` |
| S31 | tokio-console | call | `view::async_ops::<AsyncOpsTable as TableList<9>>::render` → `state::tasks::TasksState::task` | tokio-console/src/view/async_ops.rs:129 | 맞음 | `state.tasks_state().task(task_id)` |
| S32 | tokio-console | call | `view::resource::ResourceView::render` → `view::table::TableListState<T, N>::render` | tokio-console/src/view/resource.rs:115 | 맞음 | `self.async_ops_table…render(styles, frame, async_ops_area, state, ctx)`(TableListState) |
| S33 | tokio-console | call | `ConsoleLayer::new` → `ConsoleLayer::builder` | console-subscriber/src/lib.rs:250 | 맞음 | `Self::builder().build()` |
| S34 | tokio-console | call | `builder::Builder::spawn` → `builder::console_filter` | console-subscriber/src/builder.rs:531 | 맞음 | `FilterFn::new(console_filter as fn…)`. 함수를 값으로 넘김(안에 정의한 함수) |
| S35 | tokio-console | call | `view::tasks::<TasksTable as TableList<12>>::render` → `view::table::TableListState<T, N>::len` | tokio-console/src/view/tasks.rs:182 | 맞음 | `table_list_state.len()` |
| S36 | tokio-console | call | `view::table::TableListState<T, N>::key_input` → `view::table::TableListState<T, N>::scroll_to_last` | tokio-console/src/view/table.rs:92 | 맞음 | `Char('G') => self.scroll_to_last()` |
| S37 | tokio-console | dyn | `warnings::Linter<T>::check` → `warnings::<NeverYielded as Warn<Task>>::check` | tokio-console/src/warnings.rs:79 | 맞음 | `self.0.check(val)`, `Arc<dyn Warn<T>>`. NeverYielded는 Warn<Task> 구현 |
| S38 | tokio-console | dyn | `aggregator::id_data::IdData<T>::as_proto_list` → `stats::<TaskStats as ToProto>::to_proto` | console-subscriber/src/aggregator/id_data.rs:60 | 틀림 | `d.to_proto(base_time)`. as_proto_list를 부르는 것은 tasks, resources, async_ops(`IdData<Task>` 등, aggregator/mod.rs:345, 353, 362)뿐이라 T가 TaskStats나 `Arc<TaskStats>`가 되지 않음. 구현체마다 잇는 dyn 규칙의 과대 근사 |
| S39 | tokio-console | dyn | `stats::PollStats<H>::end_poll` → `stats::<Histogram as RecordDuration>::record_duration` | console-subscriber/src/stats.rs:562 | 맞음 | `poll_histogram.record_duration(elapsed)`. TaskStats의 `PollStats<Histogram>` |
| S40 | tokio-console | dyn | `aggregator::id_data::IdData<T>::drop_closed` → `aggregator::<AsyncOp as Unsent>::is_unsent` | console-subscriber/src/aggregator/id_data.rs:106 | 틀림 | `stats.is_unsent()`의 stats는 R(`Arc<TaskStats>`, `Arc<ResourceStats>`, `Arc<AsyncOpStats>`)의 값. aggregator의 AsyncOp는 R이 되지 않아 `<AsyncOp as Unsent>::is_unsent`에 닿지 않음. dyn 규칙의 과대 근사 |
| S41 | tokio-console | spawn | `builder::Builder::spawn` → `Server::serve` | console-subscriber/src/builder.rs:559 | 맞음 | `thread::Builder::spawn` 안 `runtime.block_on(async move { … server.serve().await })` |
| S42 | tokio-console | spawn | `record::Recorder::new` → `record::record_io` | console-subscriber/src/record.rs:65 | 맞음 | `thread::spawn` 안의 `record_io(file, rx)` |
| S43 | tokio-console | net | `conn::Connection::connect` → `<Server as Instrument>::watch_state` | tokio-console/src/conn.rs:166 | 맞음 | 생성된 InstrumentClient의 `client.watch_state(state_request)`. 서버 구현이 console-subscriber/src/lib.rs:1254 |
| S44 | tokio-console | net | `conn::Connection::connect` → `<Server as Instrument>::watch_updates` | tokio-console/src/conn.rs:164 | 맞음 | `client.watch_updates(update_request)`, 서버 구현 lib.rs:1199 |
| S45 | rustypaste | call | `server::delete` → `server::request_path_join` | src/server.rs:288 | 맞음 | `request_path_join(…)` |
| S46 | rustypaste | call | `paste::Paste::store_file` → `paste::PasteType::get_path` | src/paste.rs:154 | 맞음 | `self.type_.get_path(&config.server.upload_path)?` |
| S47 | rustypaste | call | `paste::Paste::store_file` → `random::RandomURLConfig::generate` | src/paste.rs:214 | 맞음 | `if let Some(random_url) = &config.paste.random_url` 안의 `random_url.generate()` |
| S48 | rustypaste | call | `paste::PasteType::get_path` → `util::safe_path_join` | src/paste.rs:86 | 맞음 | `if dir.is_empty() {…} else { util::safe_path_join(…) }`의 else 쪽 |
| S49 | rustypaste | call | `server::upload` → `header::parse_header_filename` | src/server.rs:372 | 맞음 | `header::parse_header_filename(request.headers())?` |
| S50 | rustypaste | call | `setup` → `paste::PasteType::get_path` | src/main.rs:80 | 맞음 | `paste_type.get_path(&server_config.upload_path)?` |
| S51 | rustypaste | call | `server::list` → `auth::unauthorized_error` | src/server.rs:510 | 맞음 | `#[actix_web_grants::protect(…, error = unauthorized_error)]`. 속성 매크로가 만든 list 본문이 권한이 없을 때 부름 |
| S52 | rustypaste | call | `main` → `server::configure_routes` | src/main.rs:259 | 맞음 | `.configure(server::configure_routes)`. 함수를 값으로 넘겨 App이 부름 |
| S53 | rustypaste | spawn | `setup` → `password::delete_password_file` | src/main.rs:141 | 맞음 | `thread::spawn(move \|\| loop {…})` 안, `match fs::remove_file(&file) { Ok(()) => … }` 분기 |
| S54 | rustypaste | spawn | `setup` → `util::get_expired_files` | src/main.rs:136 | 맞음 | 같은 spawn 클로저, `if cleanup_config.enabled` 안 |
| S55 | rustypaste | spawn | `setup` → `util::get_orphaned_password_files` | src/main.rs:148 | 맞음 | 같은 spawn 클로저, `if cleanup_config.enabled` 안 |
| S56 | rustypaste | mw | `server::delete` → `auth::extract_tokens` | src/server.rs:618 | 맞음 | delete가 등록된 scope의 `.wrap(GrantsMiddleware::with_extractor(extract_tokens))`. 요청마다 extract_tokens를 부름 |
| S57 | rustypaste | mw | `server::version` → `auth::handle_unauthorized_error` | src/server.rs:620 | 맞음 | version이 등록된 scope의 `.wrap(ErrorHandlers::new().handler(StatusCode::UNAUTHORIZED, handle_unauthorized_error))` |
| S58 | rustypaste | mw | `server::list` → `auth::extract_tokens` | src/server.rs:618 | 맞음 | list, 위 56과 같은 wrap |
| S59 | rustypaste | mw | `server::serve` → `auth::extract_tokens` | src/server.rs:618 | 맞음 | serve, 위 56과 같은 wrap |


## 7. 11-2 다시 판정

11-2(일반화 코드의 dyn 엣지 좁히기와 `?`에서 `From` 구현으로 가는 엣지, BUILD-GUIDE 2.1)의 바이너리로 같은 고정 커밋의 데이터를 다시 만들고 위 표본을 다시 봤다. 색인은 위와 같은 rust-analyzer 1.99.1로 만든 것이다. 네 대상의 엣지는 1575개에서 1527개가 됐다. 빠진 48개는 모두 `conf: "inferred"`인 dyn 엣지이고 더해진 엣지는 없다.

| 표본 | 엣지 | 남음 | 빠짐 | 남은 것 중 맞음 | 남은 것 중 건너뜀 | 남은 것 중 틀림 | 맞음 / 남음 |
|---|---|---|---|---|---|---|---|
| 무작위 U | 50 | 46 | 4 | 46 | 0 | 0 | 100% |
| 층화 S | 59 | 57 | 2 | 56 | 1 | 0 | 98.2% |

- 남은 엣지는 데이터에서 그대로이고 코드도 같은 커밋이라 위 판정을 그대로 씀
- 빠진 U5, U16(건너뜀): from_success의 `other`는 `&WithOutput<…>`와 `&ExecuteResponse`라 `<&T as IsSuccess>` 구현만 남음. drop_closed의 R은 `Arc<…Stats>`라 `impl DroppedAt for Arc<T>`만 남음. 그 전달용 구현에서 구체 구현으로 가는 엣지는 남아 있음
- 빠진 U33, S38, S40(틀림): `IdData<T>`의 T와 `Arc<T>`의 T를 부르는 곳(aggregator/mod.rs의 필드 타입)에서 따라가 TaskStats, ResourceStats, AsyncOpStats와 Task, Resource, AsyncOp를 가름
- 빠진 U22(맞음): `with_preprocessor<P: Preprocessor>`를 저장소 안에서 부르는 것은 통합 시험의 Spy 타입뿐이라 LinkPreprocessor로 가는 엣지가 빠짐. 위에서는 공개 API라 넘어올 수 있다고 맞음으로 봤지만 11-2 규칙은 저장소 안의 부르는 곳만 셈(닫힌 세계). 맞았던 엣지를 하나 잃은 것이고 규칙을 정하며 받아들인 비용임
- 남은 S23(건너뜀): `<&T as IsSuccess>`의 T는 with_coordinator의 응답 타입인데, 그 값이 클로저의 반환값이라 타입을 읽지 못해 좁히지 않음
- 건너뜀을 틀림으로 세면 남은 엣지 기준 U 100%(46개 중 46), S 98.2%(57개 중 56)
- 새 씨앗(20261126)으로 다시 뽑은 무작위 표본 60개의 판정은 docs/RESULT-rust-11.md의 11-2 절 4장
