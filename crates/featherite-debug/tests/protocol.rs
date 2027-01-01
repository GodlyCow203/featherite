//! Checks what the debugger tells a JVM, and that it copes with bad answers.

mod fake;

use std::{
    io::{Read, Write},
    net::TcpListener,
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    },
    thread::sleep,
    time::{Duration, Instant},
};

use fake::*;
use featherite_debug::{Breakpoint, Debugger, Event, Frame, Reply, Step, StopReason, Thread, Variable};

const STEP: u8 = 1;
const BREAKPOINT: u8 = 2;
const EXCEPTION: u8 = 4;
const PREPARE: u8 = 8;

#[track_caller]
fn until<T>(mut check: impl FnMut() -> Option<T>) -> T {
    let end = Instant::now() + Duration::from_secs(10);
    loop {
        if let Some(found) = check() {
            return found;
        }
        assert!(Instant::now() < end, "timed out");
        sleep(Duration::from_millis(1));
    }
}

#[track_caller]
fn event(debugger: &mut Debugger) -> Event {
    until(|| debugger.poll())
}

#[track_caller]
fn get<T>(mut reply: Reply<T>) -> Result<T, String> {
    until(|| reply.try_get())
}

fn attach(fake: &Fake) -> Debugger {
    let mut debugger = Debugger::attach(fake.port, || {});
    assert_eq!(event(&mut debugger), Event::Connected { vm: "Fake 25".into() });
    debugger
}

fn on(line: usize, condition: Option<&str>) -> Breakpoint {
    Breakpoint { class: "a/Main".into(), line, condition: condition.map(Into::into) }
}

fn is_set(line: usize, ok: bool) -> Event {
    Event::BreakpointSet { class: "a/Main".into(), line, ok }
}

fn frame() -> Frame {
    let (class, method) = ("a/Main".into(), "run".into());
    Frame { id: 77, class, method, file: Some("Main.java".into()), line: Some(6) }
}

/// A debugger that is stopped at a breakpoint.
fn stopped(fake: &Fake) -> Debugger {
    let mut debugger = attach(fake);
    debugger.set_breakpoints(vec![on(6, None)]);
    assert_eq!(event(&mut debugger), is_set(6, true));
    fake.hit(fake.requests(BREAKPOINT)[0].id);
    let expected = Event::Stopped { thread: THREAD, reason: StopReason::Breakpoint, frames: vec![frame()] };
    assert_eq!(event(&mut debugger), expected);
    debugger
}

fn variable(name: &str, ty: &str, value: &str) -> Variable {
    Variable { name: name.into(), ty: ty.into(), value: value.into(), children: None }
}

#[test]
fn breakpoints_go_to_every_place_of_a_line() {
    let fake = Fake::start();
    let mut debugger = attach(&fake);
    debugger.set_breakpoints(vec![on(5, None), on(6, None), on(7, None)]);
    for expected in [is_set(5, true), is_set(6, true), is_set(7, false)] {
        assert_eq!(event(&mut debugger), expected);
    }
    let only = |at: Vec<u8>| [int(1), vec![7], at].concat();
    let places: Vec<_> = fake.requests(BREAKPOINT).into_iter().map(|r| r.modifiers).collect();
    assert_eq!(places, [only(in_run(0)), only(in_run(8)), only(in_run(4))]);
    let classes: Vec<_> = fake.requests(PREPARE).into_iter().map(|r| r.modifiers).collect();
    let named = |pattern: &str| [int(1), vec![5], string(pattern)].concat();
    assert_eq!(classes, [named("a.Main$*"), named("a.Main")]);
    assert!(fake.change(|s| s.requests.iter().all(|r| r.policy == 1)), "only the event's thread is suspended");
}

#[test]
fn a_new_set_only_changes_what_is_different() {
    let fake = Fake::start();
    let mut debugger = attach(&fake);
    debugger.set_breakpoints(vec![on(5, None), on(6, None), on(6, None)]);
    event(&mut debugger);
    event(&mut debugger);
    let before = fake.requests(BREAKPOINT);
    debugger.set_breakpoints(vec![on(6, None)]);
    assert_eq!(event(&mut debugger), is_set(6, true));
    let left = fake.requests(BREAKPOINT);
    assert_eq!(left.iter().map(|r| r.id).collect::<Vec<_>>(), [before[2].id]);

    // A removed breakpoint can still be hit once. Nobody would notice that
    // the thread has stopped, so it has to go on.
    fake.hit(before[0].id);
    fake.wait(|s| s.suspended == 0 && s.log.iter().any(|(c, _)| *c == (11, 3)));
    debugger.set_breakpoints(vec![]);
    fake.wait(|s| s.requests.is_empty());
    assert_eq!(debugger.poll(), None);
}

#[test]
fn breakpoints_work_in_classes_that_load_later() {
    let fake = Fake::start();
    let mut debugger = attach(&fake);
    debugger.set_breakpoints(vec![on(20, None), Breakpoint { class: "a/Missing".into(), line: 1, condition: None }]);
    assert_eq!(event(&mut debugger), is_set(20, false));
    fake.load_inner();
    assert_eq!(event(&mut debugger), is_set(20, true));
    fake.wait(|s| s.suspended == 0);
    let log: Vec<_> = fake.change(|s| s.log.iter().map(|(c, _)| *c).collect());
    let last = |command| log.iter().rposition(|c| *c == command).unwrap();
    assert!(last((15, 1)) < last((11, 3)), "the class must not run before its breakpoint is set");
    assert_eq!(debugger.poll(), None, "nothing is known about a class that is not loaded");
}

#[test]
fn shows_frames_variables_and_children() {
    let fake = Fake::start();
    fake.change(|s| s.array_length = 250);
    let mut debugger = stopped(&fake);
    let variables = get(debugger.variables(THREAD, 77)).unwrap();
    let names: Vec<_> = variables.iter().map(|v| (v.name.as_str(), v.ty.as_str(), v.value.as_str())).collect();
    let expected = [
        ("this", "a.Main", "Main"),
        ("count", "long", "4"),
        ("text", "java.lang.String", "\"hello\""),
        ("numbers", "int[]", "int[250]"),
    ];
    assert_eq!(names, expected);
    let this = get(debugger.children(variables[0].children.unwrap())).unwrap();
    assert_eq!(this, [variable("title", "java.lang.String", "\"hello\"")]);

    let pages = get(debugger.children(variables[3].children.unwrap())).unwrap();
    assert_eq!(pages.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(), ["[0..99]", "[100..199]", "[200..249]"]);
    let page = get(debugger.children(pages[2].children.unwrap())).unwrap();
    assert_eq!((page.len(), &page[49]), (50, &variable("[249]", "int", "249")));

    let value = |path| get(debugger.evaluate(THREAD, 77, path));
    assert_eq!(value(" numbers[7] "), Ok(variable("numbers[7]", "int", "7")));
    assert_eq!(value("numbers.length").unwrap().value, "250");
    assert_eq!(value("title").unwrap().value, "\"hello\"");
    assert_eq!(value("TOTAL").unwrap().value, "1099511627776");
    assert!(value("later").is_err(), "not declared yet at this point");
    let threads = get(debugger.threads()).unwrap();
    assert_eq!(threads, [Thread { id: THREAD, name: "main".into(), suspended: true }]);

    debugger.resume();
    assert_eq!(event(&mut debugger), Event::Resumed);
    let outdated = "The program has continued since then";
    assert_eq!(get(debugger.variables(THREAD, 77)).unwrap_err(), outdated);
    assert_eq!(get(debugger.evaluate(THREAD, 77, "count")).unwrap_err(), outdated);
    assert_eq!(get(debugger.children(variables[0].children.unwrap())).unwrap_err(), outdated);
    assert_eq!(fake.change(|s| s.suspended), 0);

    // The JVM may forget the objects, with the right count for each.
    let released = fake.change(|s| s.log.iter().find(|(c, _)| *c == (1, 14)).unwrap().1.clone());
    let text = released[4..].chunks(12).find(|c| c[..8] == TEXT.to_be_bytes()).unwrap();
    assert_eq!(text[8..], int(3));
}

#[test]
fn conditions_decide_about_stopping() {
    let fake = Fake::start();
    let mut debugger = attach(&fake);
    for (condition, stops, fails) in [
        ("count == 4 && text == \"hello\"", true, false),
        ("count > 4", false, false),
        ("numbers[1] != 1", false, false),
        ("TOTAL > count", true, false),
        ("count ~ 4", true, true),
        ("missing == 4", true, true),
        ("  ", true, false),
    ] {
        debugger.set_breakpoints(vec![on(6, Some(condition))]);
        assert_eq!(event(&mut debugger), is_set(6, true));
        fake.hit(fake.requests(BREAKPOINT)[0].id);
        if stops {
            assert!(matches!(event(&mut debugger), Event::Stopped { .. }), "{condition}");
            if fails {
                assert!(matches!(event(&mut debugger), Event::Failed(text) if text.contains(condition)));
            }
            debugger.resume();
            assert_eq!(event(&mut debugger), Event::Resumed);
        } else {
            fake.wait(|s| s.suspended == 0);
        }
        get(debugger.threads()).unwrap();
        assert_eq!(debugger.poll(), None, "{condition}");
    }
}

#[test]
fn steps_skip_the_jdk_and_replace_each_other() {
    let fake = Fake::start();
    let mut debugger = stopped(&fake);
    debugger.step(THREAD, Step::Into);
    assert_eq!(event(&mut debugger), Event::Resumed);
    let steps = fake.requests(STEP);
    let skip = |p: &str| [vec![6], string(p)].concat();
    let once = [vec![1], int(1)].concat();
    let line = [vec![10], id(THREAD, 8), int(1), int(0)].concat();
    let expected = [int(5), line, skip("java.*"), skip("jdk.*"), skip("sun.*"), once].concat();
    assert_eq!(steps[0].modifiers, expected);
    assert_eq!(fake.change(|s| s.suspended), 0);

    // A breakpoint ends the step, which would otherwise stop again later.
    fake.hit(fake.requests(BREAKPOINT)[0].id);
    assert!(matches!(event(&mut debugger), Event::Stopped { reason: StopReason::Breakpoint, .. }));
    assert!(fake.requests(STEP).is_empty());
    debugger.step(THREAD, Step::Over);
    assert_eq!(event(&mut debugger), Event::Resumed);
    fake.events(1, &[fake.located(STEP, fake.requests(STEP)[0].id, in_run(4))]);
    assert!(matches!(event(&mut debugger), Event::Stopped { reason: StopReason::Step, .. }));
    assert!(fake.requests(STEP).is_empty());
}

#[test]
fn exceptions_that_the_jdk_catches_are_left_out() {
    let fake = Fake::start();
    let mut debugger = attach(&fake);
    debugger.break_on_exceptions(true, false);
    fake.wait(|s| s.requests.len() == 1);
    let request = fake.requests(EXCEPTION).remove(0);
    assert_eq!(request.modifiers, [int(1), vec![8], id(0, 5), vec![1, 0]].concat());
    let thrown = |caught_at: Vec<u8>| {
        let exception = [vec![b'L'], id(40, 8)].concat();
        fake.events(1, &[[fake.located(EXCEPTION, request.id, in_run(4)), exception, caught_at].concat()]);
    };
    thrown(location(1, 5, 0));
    fake.wait(|s| s.suspended == 0 && s.log.iter().any(|(c, _)| *c == (11, 3)));
    thrown(in_run(8));
    let reason = StopReason::Exception { class: "a.Main".into(), message: None };
    assert_eq!(event(&mut debugger), Event::Stopped { thread: THREAD, reason, frames: vec![frame()] });
}

#[test]
fn pausing_suspends_everything_once() {
    let fake = Fake::start();
    let mut debugger = attach(&fake);
    debugger.pause();
    debugger.pause();
    let expected = Event::Stopped { thread: THREAD, reason: StopReason::Pause, frames: vec![frame()] };
    assert_eq!(event(&mut debugger), expected);
    assert_eq!(get(debugger.frames(THREAD)), Ok(vec![frame()]));
    debugger.resume();
    assert_eq!(event(&mut debugger), Event::Resumed);
    assert_eq!((fake.change(|s| s.suspended), debugger.poll()), (0, None));
}

#[test]
fn a_program_that_waits_at_its_start_is_released() {
    for sets_breakpoints in [true, false] {
        let fake = Fake::start();
        let debugger = attach(&fake);
        if sets_breakpoints {
            debugger.set_breakpoints(vec![on(6, None)]);
        }
        let started = Instant::now();
        fake.events(2, &[[vec![90], int(0), id(THREAD, 8)].concat()]);
        fake.wait(|s| s.suspended == 0 && s.log.iter().any(|(c, _)| *c == (1, 9)));
        assert_eq!(started.elapsed() < Duration::from_millis(900), sets_breakpoints);
    }
}

#[test]
fn works_without_optional_information() {
    let fake = Fake::start();
    fake.change(|s| {
        for command in [(2, 7), (6, 2)] {
            s.trouble.insert(command, Trouble::Error(101));
        }
        s.trouble.insert((1, 14), Trouble::Error(99));
    });
    let mut debugger = attach(&fake);
    debugger.set_breakpoints(vec![on(6, None)]);
    event(&mut debugger);
    fake.hit(fake.requests(BREAKPOINT)[0].id);
    let Event::Stopped { frames, .. } = event(&mut debugger) else { panic!() };
    assert_eq!(frames, [Frame { file: None, ..frame() }]);
    let variables = get(debugger.variables(THREAD, 77)).unwrap();
    let names: Vec<_> = variables.iter().map(|v| (v.name.as_str(), v.value.as_str())).collect();
    assert_eq!(names, [("this", "Main"), ("arg0", "4"), ("arg1", "\"hello\""), ("arg2", "int[3]")]);
    debugger.resume();
    assert_eq!(event(&mut debugger), Event::Resumed);
}

#[test]
fn strange_answers_only_affect_what_was_asked() {
    let fake = Fake::start();
    let debugger = stopped(&fake);
    let variables = || get(debugger.variables(THREAD, 77));
    let numbers = variables().unwrap()[3].children.unwrap();

    fake.change(|s| s.trouble.insert((10, 1), Trouble::Huge));
    assert_eq!(variables().unwrap()[2].value, "a String that is too long to show");
    fake.change(|s| s.trouble.insert((10, 1), Trouble::Error(20)));
    assert_eq!(variables().unwrap()[2].value, "(The object no longer exists)");
    fake.change(|s| s.trouble.insert((13, 2), Trouble::Error(20)));
    assert_eq!(get(debugger.children(numbers)).unwrap_err(), "The object no longer exists");
    fake.change(|s| s.trouble.insert((16, 1), Trouble::Data(int(i32::MAX))));
    let nonsense = "(The JVM sent an answer that makes no sense)";
    assert!(variables().unwrap()[1..].iter().all(|v| v.value == nonsense));
    fake.change(|s| s.trouble.insert((11, 6), Trouble::Data(int(i32::MAX))));
    assert!(get(debugger.frames(THREAD)).is_err());

    fake.change(|s| s.trouble.clear());
    assert_eq!(variables().unwrap()[1].value, "4");
}

#[test]
fn a_stop_is_reported_even_without_frames() {
    let fake = Fake::start();
    let mut debugger = attach(&fake);
    debugger.set_breakpoints(vec![on(6, None)]);
    event(&mut debugger);
    fake.change(|s| s.trouble.insert((11, 7), Trouble::Error(113)));
    fake.hit(fake.requests(BREAKPOINT)[0].id);
    assert!(matches!(event(&mut debugger), Event::Stopped { frames, .. } if frames.is_empty()));
}

#[test]
fn a_program_that_dies_answers_every_question() {
    let fake = Fake::start();
    let mut debugger = stopped(&fake);
    fake.change(|s| s.trouble.insert((16, 3), Trouble::Die));
    let replies = [debugger.variables(THREAD, 77), debugger.variables(THREAD, 77)];
    for reply in replies {
        assert_eq!(get(reply).unwrap_err(), "The program is no longer connected");
    }
    assert_eq!(event(&mut debugger), Event::Disconnected);
    assert!(get(debugger.threads()).is_err());
    debugger.detach();
    assert_eq!(debugger.poll(), None);
}

#[test]
fn leaving_disposes_of_the_connection() {
    for detach in [true, false] {
        let fake = Fake::start();
        let mut debugger = stopped(&fake);
        if detach {
            debugger.detach();
            assert_eq!(event(&mut debugger), Event::Disconnected);
        }
        drop(debugger);
        fake.wait(|s| s.log.last().unwrap().0 == (1, 6));
    }
}

#[test]
fn leaving_cleans_up_by_hand_if_it_has_to() {
    let fake = Fake::start();
    let debugger = stopped(&fake);
    fake.change(|s| s.trouble.insert((1, 6), Trouble::Error(99)));
    debugger.break_on_exceptions(true, true);
    drop(debugger);
    fake.wait(|s| {
        let breakpoints_cleared = s.log.iter().any(|(c, _)| *c == (15, 3));
        breakpoints_cleared && s.suspended == 0 && s.requests.iter().all(|r| r.kind == BREAKPOINT)
    });
}

#[test]
fn hot_swap_gives_the_reason_of_the_jvm() {
    let fake = Fake::start();
    let mut debugger = stopped(&fake);
    let swap = |debugger: &Debugger, class: &str| get(debugger.hot_swap(vec![(class.into(), vec![1, 2, 3])]));
    assert_eq!(swap(&debugger, "a/NotLoaded"), Ok(()));
    assert!(!fake.change(|s| s.log.iter().any(|(c, _)| *c == (1, 18))));

    let before = fake.requests(BREAKPOINT)[0].id;
    assert_eq!(swap(&debugger, "a/Main"), Ok(()));
    let sent = fake.change(|s| s.log.iter().find(|(c, _)| *c == (1, 18)).unwrap().1.clone());
    assert_eq!(sent, [int(1), id(MAIN, 5), int(3), vec![1, 2, 3]].concat());
    assert_eq!(event(&mut debugger), is_set(6, true));
    let after = fake.requests(BREAKPOINT);
    assert!(after.len() == 1 && after[0].id != before, "the breakpoint was set again");

    fake.change(|s| s.trouble.insert((1, 18), Trouble::Error(64)));
    assert_eq!(swap(&debugger, "a/Main").unwrap_err(), "The JVM can't add, remove or change fields of a running class");
    fake.change(|s| s.trouble.insert((1, 17), Trouble::Data(vec![0; 32])));
    assert!(swap(&debugger, "a/Main").unwrap_err().contains("can't replace"));
}

#[test]
fn waits_for_a_program_that_is_still_starting() {
    // Taken and freed again, so that nothing listens on it at first.
    let address = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap();
    let wakes = Arc::new(AtomicUsize::new(0));
    let counter = wakes.clone();
    let mut debugger = Debugger::attach(address.port(), move || {
        counter.fetch_add(1, Ordering::SeqCst);
    });
    debugger.set_breakpoints(vec![on(6, None)]);
    sleep(Duration::from_millis(150));
    assert_eq!(debugger.poll(), None);
    let _fake = Fake::serve(TcpListener::bind(address).unwrap());
    assert!(matches!(event(&mut debugger), Event::Connected { .. }));
    assert_eq!(event(&mut debugger), is_set(6, true));
    until(|| (wakes.load(Ordering::SeqCst) == 2).then_some(()));
}

#[test]
fn gives_up_when_nothing_or_something_else_answers() {
    let address = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap();
    let mut debugger = Debugger::attach_within(address.port(), Duration::from_millis(50), || {});
    assert!(matches!(event(&mut debugger), Event::Failed(_)));
    assert_eq!(event(&mut debugger), Event::Disconnected);

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let other = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        stream.read_exact(&mut [0; 14]).unwrap();
        stream.write_all(b"HTTP/1.1 400 Bad Request\r\n").unwrap();
    });
    let mut debugger = Debugger::attach(port, || {});
    assert!(matches!(event(&mut debugger), Event::Failed(text) if text.contains("not a JVM")));
    assert_eq!(event(&mut debugger), Event::Disconnected);
    other.join().unwrap();
}

#[test]
fn detaching_works_before_anything_has_answered() {
    let address = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap();
    let mut debugger = Debugger::attach(address.port(), || {});
    let mut threads = debugger.threads();
    debugger.detach();
    assert_eq!(event(&mut debugger), Event::Disconnected);
    assert!(until(|| threads.try_get()).is_err());
    assert!(threads.try_get().is_none(), "an answer is given once");
}
