use super::*;
use crate::window::Stage;

fn drag(stage: &mut Stage, e: &mut Editor, a: Point, b: Point) {
    stage.press(e, a.0, a.1);
    stage.point(e, b.0, b.1);
    stage.release(e);
}

fn snap(stage: &Stage, name: &str) {
    if let Some(dir) = std::env::var_os("REPLAY_LOOKS") {
        let (w, h, mut pixels) = stage.read().unwrap();
        let dir = PathBuf::from(dir);
        std::fs::create_dir_all(&dir).unwrap();
        picture::save(&dir.join(format!("{name}.png")), w, h, &mut pixels).unwrap();
    }
}

// Deliberately artificial application for an editing exercise and for documentation.
// No desktop data, names, profile or other local information are used.
fn fixture() -> Shot {
    let (width, height) = (848, 512);
    let c = Canvas::new(None, (width, height), 1.).unwrap();
    c.begin(hex(0xf6f5f2));
    let dark = hex(0x202128);
    let muted = hex(0x6a6d74);
    let blue = hex(0x294ab1);
    let title = |x: f32, y: f32, s: &str, style, ink| c.text(rect(x, y, 350., 32.), s, style, ink, Align::Left);
    c.disc((38., 37.), 13., blue);
    c.disc((43., 33.), 5., hex(0xffffff));
    title(63., 20., "Orbit", Style::Title, dark);
    title(174., 22., "Обзор", Style::Strong, blue);
    title(253., 22., "Статистика", Style::Body, muted);
    title(354., 22., "Команда", Style::Body, muted);
    c.fill(rect(679., 18., 138., 38.), 7., blue);
    c.text(rect(679., 18., 138., 38.), "Новый проект", Style::Strong, hex(0xffffff), Align::Centre);
    c.hair(0., 74., 848., 0., hex(0xe1e0dd));
    title(32., 97., "Обзор проекта", Style::Title, dark);
    title(615., 99., "Доступ", Style::Small, muted);
    title(672., 99., "demo@example.org", Style::Strong, dark);
    let box_ = rect(32., 156., 784., 320.);
    c.fill(box_, 14., hex(0xffffff));
    c.stroke(box_, 14., 1., hex(0xe2e1de));
    title(60., 171., "Просмотры", Style::Strong, muted);
    c.text(rect(57., 207., 220., 54.), "28 460", Style::Huge, dark, Align::Left);
    title(225., 224., "+18,4 %", Style::Strong, hex(0x268261));
    c.fill(rect(643., 183., 145., 36.), 7., hex(0xf1f1f6));
    c.text(rect(643., 183., 145., 36.), "Последние 30 дней", Style::Strong, dark, Align::Centre);
    for y in [280., 325., 370., 415.] {
        c.hair(60., y, 728., 0., hex(0xebebef));
    }
    for i in 0..28 {
        let n = i as f32;
        let height = (25. + n * 3.5 + 13. * (n * 1.57).sin() + 16. * (n * 0.53).cos()).max(20.);
        c.fill(rect(62. + n * 26., 415. - height, 15., height), 3., if i >= 22 { blue } else { hex(0x9badf0) });
    }
    for (i, d) in ["01 дек", "08 дек", "15 дек", "22 дек", "29 дек"].into_iter().enumerate() {
        title(60. + 170. * i as f32, 422., d, Style::Small, muted);
    }
    c.end().unwrap();
    Shot { width, height, pixels: c.read().unwrap() }
}

#[test]
fn draw_navigate_crop_redo_and_save_new_copy() {
    // Render documentation in a dedicated, single-test invocation only.
    if std::env::var_os("REPLAY_RENDER_RU").is_some() {
        i18n::set(config::Lang::Ru);
    }
    let home = std::env::temp_dir().join(format!("replay-edit-image-{}", std::process::id()));
    let mut cfg = Config::default();
    cfg.theme = config::Theme::Dark;
    cfg.output.folder = home.clone();
    cfg.output.by_game = false;
    cfg.shots.clipboard = false;
    let mut s = Stage::new((1200., 780.), 1.).unwrap();
    let mut app = Editor::new(fixture(), "Orbit".into(), cfg, Waker::NONE);
    let source = app.source.pixels.clone();
    s.frame(&mut app);
    // Workspace 164..1200 × 100..734. The source starts at 258,161.
    let p = |x: f32, y: f32| (x + 258., y + 161.);
    let click = |s: &mut Stage, e: &mut Editor, x, y| {
        let (x, y) = p(x, y);
        s.click(e, x, y);
    };
    s.key(&mut app, VK_R, false);
    drag(&mut s, &mut app, p(669., 10.), p(826., 65.));
    assert_eq!(app.sheet.marks[0].area(), rect(669., 10., 157., 55.));
    s.key(&mut app, VK_A, false);
    drag(&mut s, &mut app, p(562., 116.), p(659., 42.));
    s.key(&mut app, VK_N, false);
    click(&mut s, &mut app, 627., 31.);
    click(&mut s, &mut app, 614., 198.);
    s.key(&mut app, VK_X, false);
    drag(&mut s, &mut app, p(668., 103.), p(807., 126.));
    s.key(&mut app, VK_T, false);
    click(&mut s, &mut app, 380., 98.);
    s.input.text = "Создайте проект".into();
    s.frame(&mut app);
    s.key(&mut app, VK_RETURN, false);
    assert_eq!(app.sheet.marks[5].label, "Создайте проект");
    s.key(&mut app, VK_V, false);
    s.point(&mut app, 0., 0.);
    snap(&s, "annotate");
    s.key(&mut app,VK_B,true);
    assert!(app.design.is_some());
    s.point(&mut app,0.,0.);
    snap(&s,"annotate-style");
    s.key(&mut app,VK_RETURN,false);
    assert!(app.sheet.frame.is_some()&&app.design.is_none());
    s.frame(&mut app);
    snap(&s,"annotate-style-ready");
    s.key(&mut app,VK_Z,true);
    assert!(app.sheet.frame.is_none());
    s.key(&mut app,VK_B,true);
    s.key(&mut app,VK_ESCAPE,false);
    assert!(app.sheet.frame.is_none()&&app.design.is_none());

    s.key(&mut app, VK_B, false);
    drag(&mut s, &mut app, p(68., 302.), p(270., 417.));
    s.key(&mut app, VK_DELETE, false);
    assert_eq!(app.sheet.marks.len(), 6);
    s.key(&mut app, VK_Z, true);
    assert_eq!(app.sheet.marks.len(), 7);
    s.key(&mut app, VK_Y, true);
    assert_eq!(app.sheet.marks.len(), 6);
    s.key(&mut app, VK_C, false);
    drag(&mut s, &mut app, p(11., 6.), p(840., 500.));
    assert_eq!(app.sheet.crop, rect(11., 6., 829., 494.));
    assert!(!app.closing());
    s.key(&mut app, VK_ESCAPE, false);
    assert!(!app.ask_close);
    s.key(&mut app, VK_S, true);
    let start = Instant::now();
    while app.busy.is_some() {
        assert!(start.elapsed().as_secs() < 10);
        std::thread::sleep(std::time::Duration::from_millis(10));
        s.frame(&mut app);
    }
    let path = app.last.take().unwrap();
    let (width, height, pixels) = picture::load(&path).unwrap();
    assert_eq!((width, height), (829, 494));
    let offset = ((110 - 6) * width as usize + 685 - 11) * 4;
    assert_eq!(&pixels[offset..offset + 4], &[14, 14, 14, 255]);
    assert_eq!(pixels, app.sheet.render(&app.source, 100).unwrap().pixels);
    assert_eq!(source, app.source.pixels);
    assert!(app.closing());
    std::fs::remove_file(path).unwrap();
    std::fs::remove_dir(home).unwrap();
}

#[test]
fn redaction_is_irreversible_in_flattened_copies_even_under_overlapping_effects() {
    let mut a = Shot { width: 128, height: 90, pixels: vec![255; 128 * 90 * 4] };
    let b = Shot { width: a.width, height: a.height, pixels: a.pixels.clone() };
    for y in 22..46 {
        for x in 33..80 {
            let idx = (128 * y + x) * 4;
            a.pixels[idx..idx + 3].fill(0);
        }
    }
    let mut sheet = Sheet::new(&a);
    for (tool, start, end) in [
        (Tool::Blur, (0., 0.), (92., 65.)),
        (Tool::Pixel, (7., 10.), (109., 80.)),
        (Tool::Cover, (33., 22.), (80., 46.)),
        (Tool::Lens, (16., 13.), (104., 65.)),
        (Tool::Arrow, (1., 2.), (112., 89.)),
    ] {
        let mut m = Mark::new(tool, start, 0x797300, 4.);
        m.stretch(end, false);
        sheet.marks.push(m);
    }
    for scale in [100, 75, 25] {
        let first = sheet.render(&a, scale).unwrap();
        let second = sheet.render(&b, scale).unwrap();
        assert_eq!(first.pixels, second.pixels);
    }
}

#[test]
fn resize_move_and_undo_at_150_percent() {
    let mut app = Editor::new(fixture(), "Scale".into(), Config::default(), Waker::NONE);
    let mut stage = Stage::new((760., 520.), 1.5).unwrap();
    stage.frame(&mut app);
    s_move(&mut app, &mut stage);
    snap(&stage, "annotate-small");
    fn s_move(app: &mut Editor, stage: &mut Stage) {
        stage.key(app, VK_L, false);
        drag(stage, app, (250., 240.), (520., 320.));
        let line = app.sheet.marks[0].clone();
        stage.key(app, VK_V, false);
        drag(stage, app, (385., 280.), (411., 306.));
        assert_ne!(line, app.sheet.marks[0]);
        stage.key(app, VK_Z, true);
        assert_eq!(line, app.sheet.marks[0]);
        stage.key(app, VK_R, false);
        drag(stage, app, (191., 227.), (417., 356.));
        let a = app.sheet.marks[1].clone();
        drag(stage, app, (417., 356.), (483., 400.));
        assert_eq!(a.a, app.sheet.marks[1].a);
        assert_ne!(a.b, app.sheet.marks[1].b);
    }
}

#[test]
fn code_panel_saves_a_new_png_and_keeps_the_editor_open() {
    let mut cfg = Config::default();
    cfg.theme = config::Theme::Dark;
    cfg.output.folder = std::env::temp_dir().join(format!("replay-qr-output-{}", std::process::id()));
    let mut e = Editor::new(fixture(), "Demo".into(), cfg, Waker::NONE);
    let mut s = Stage::new((1200., 780.), 1.).unwrap();
    s.frame(&mut e);
    s.key(&mut e, VK_Q, false);
    assert!(e.panel.is_some());
    s.click(&mut e, 788., 218.);
    s.input.text = "https://example.org/replay".to_string();
    s.frame(&mut e);
    s.point(&mut e, 0., 0.);
    snap(&s, "qr");
    s.click(&mut e, 797., 613.);
    let path = e.last.as_ref().expect("save generated code");
    let (width, height, pixels) = picture::load(path).unwrap();
    assert_eq!(read::qr(&Shot { width, height, pixels }).unwrap().text, "https://example.org/replay");
    std::fs::remove_file(path).unwrap();
    std::fs::remove_dir(&e.config.output.folder).unwrap();
    s.key(&mut e, VK_ESCAPE, false);
    assert!(e.panel.is_none());
    assert!(e.sheet.marks.is_empty());
}

#[test]
fn magnifier_enlarges_the_off_center_selected_point(){
    let mut shot=Shot{width:360,height:250,pixels:[18,32,48,255].repeat(360*250)};
    for y in 136..164{
        for x in 214..246{
            shot.pixels[(360*y+x)*4..(360*y+x)*4+4].copy_from_slice(&[61,120,241,255]);
        }
    }
    let mut sheet=Sheet::new(&shot);
    let mut lens=Mark::new(Tool::Lens,(180.,100.),0xffffff,2.);
    lens.stretch((280.,200.),false);
    sheet.marks.push(lens);
    for crop in [rect(0.,0.,360.,250.),rect(92.,40.,244.,183.)]{
        sheet.crop=crop;
        let result=sheet.render(&shot,100).unwrap();
        let pixel=|x,y|{
            let p=((y-crop.y as usize)*result.width as usize+x-crop.x as usize)*4;
            &result.pixels[p..p+4]
        };
        assert_eq!(pixel(230,150),&[61,120,241,255]);
        assert_eq!(pixel(255,150),&[61,120,241,255]);
        assert_eq!(pixel(271,150),&[18,32,48,255]);
    }
}

#[test]
fn annotation_preserves_transparency_and_opaque_redactions_in_saved_png(){
    let home=std::env::temp_dir().join(format!("replay-image-alpha-{}",std::process::id()));
    let mut cfg=Config::default();
    cfg.output.folder=home.clone();
    cfg.output.by_game=false;
    cfg.shots.format=ShotFormat::Png;
    let shot=Shot{width:192,height:128,pixels:[30,60,90,128].repeat(192*128)};
    let mut editor=Editor::new(shot,"Alpha".into(),cfg,Waker::NONE);
    assert!(editor.has_alpha);
    let mut mark=Mark::new(Tool::Cover,(33.,22.),0xffffff,2.);
    mark.stretch((83.,78.),false);
    editor.sheet.marks.push(mark);
    let mut stage=Stage::new((840.,540.),1.25).unwrap();
    stage.frame(&mut editor);
    stage.key(&mut editor,VK_S,true);
    let start=Instant::now();
    while editor.busy.is_some(){
        assert!(start.elapsed().as_secs()<10);
        std::thread::sleep(std::time::Duration::from_millis(10));
        stage.frame(&mut editor);
    }
    let path=editor.last.take().unwrap();
    let (w,h,pixels)=picture::load(&path).unwrap();
    assert_eq!((w,h),(192,128));
    let pos=(192*46+57)*4;
    assert_eq!(&pixels[pos..pos+4],&[14,14,14,255]);
    for (a,b) in pixels[..4].iter().zip([30,60,90,128]){assert!(a.abs_diff(b)<=1);}
    let original=std::fs::read(&path).unwrap();
    for file in [path.clone(),home.join("копия.JPEG"),home.join("копия.png")]{
        editor.finish_to(Action::SaveAs,Some(file.clone()));
        let start=Instant::now();
        while editor.busy.is_some(){
            assert!(start.elapsed().as_secs()<10);
            std::thread::sleep(std::time::Duration::from_millis(10));
            stage.frame(&mut editor);
        }
        assert_eq!(original,std::fs::read(&path).unwrap());
        if file==path {
            assert!(editor.last.is_none() && editor.alert.as_ref().unwrap().1);
            continue;
        }
        assert_eq!(editor.last.take(),Some(file.clone()));
        let data=std::fs::read(&file).unwrap();
        let jpeg=file.extension().unwrap()=="JPEG";
        assert_eq!(&data[..2],if jpeg{&[0xff,0xd8]}else{&[0x89,b'P']});
        let pixels=picture::load(&file).unwrap().2;
        assert_eq!(pixels[3],if jpeg{255}else{128});
        assert!(pixels[pos..pos+3].iter().all(|x|*x<30));
        std::fs::remove_file(file).unwrap();
    }
    std::fs::remove_file(path).unwrap();
    std::fs::remove_dir(home).unwrap();
}

#[test]
fn overlapping_spotlights_do_not_double_dim_and_redactions_stay_on_top(){
    let shot=Shot{width:256,height:144,pixels:vec![255;256*144*4]};
    let mut app=Editor::new(shot,"Steps".into(),Config::default(),Waker::NONE);
    let mut mark=|tool,a,b,ink| {
        let mut m=Mark::new(tool,a,ink,3.);
        m.stretch(b,false);
        m.filled=true;
        app.sheet.marks.push(m);
    };
    mark(Tool::Focus,(32.,16.),(128.,80.),0);
    mark(Tool::Focus,(96.,48.),(204.,100.),0);
    mark(Tool::Frame,(40.,20.),(94.,56.),0x336699);
    mark(Tool::Cover,(68.,28.),(76.,44.),0);
    mark(Tool::Oval,(40.,20.),(94.,56.),0xab3090);
    let pixels=|app:&Editor|app.sheet.render(&app.source,100).unwrap().pixels;
    let px=|image:&[u8],x:usize,y:usize|-> [u8;4] {let n=(y*256+x)*4;image[n..n+4].try_into().unwrap()};
    let before=pixels(&app);
    assert_eq!(px(&before,64,36),[0x90,0x30,0xab,255]);
    assert_eq!(px(&before,70,36),[14,14,14,255]);
    for p in [(36,18),(110,60),(142,94)]{assert_eq!(px(&before,p.0,p.1),[255;4]);}
    for y in 0..144 {
        let p=px(&before,15,y);
        assert!(p[0].abs_diff(107)<2,"Unexpected dim value at y={y}: {p:?}");
    }
    app.select(2);
    app.layer(true,true);
    let after=pixels(&app);
    assert_eq!(px(&after,64,36),[0x99,0x66,0x33,255]);
    assert_eq!(px(&after,70,36),[14,14,14,255]);
    app.history(false);
    assert_eq!(pixels(&app),before);
    app.history(true);
    assert_eq!(pixels(&app),after);
}

#[test]
fn spotlight_measure_and_fill_are_editable_in_source_coordinates(){
    if std::env::var_os("REPLAY_RENDER_RU").is_some(){i18n::set(config::Lang::Ru);}
    let mut stage=Stage::new((1200.,780.),1.).unwrap();
    let mut app=Editor::new(fixture(),"Orbit".into(),Config::default(),Waker::NONE);
    let p=|x:f32,y:f32|(x+258.,y+161.);
    for (key,a,b) in [
        (VK_F,p(602.,268.),p(795.,453.)),
        (VK_F,p(655.,6.),p(834.,65.)),
        (VK_R,p(88.,38.),p(107.,56.)),
        (VK_U,p(602.,486.),p(795.,486.)),
        (VK_A,p(470.,155.),p(638.,38.)),
    ]{
        stage.key(&mut app,key,false);
        if key==VK_R {stage.key(&mut app,VK_G,false);}
        drag(&mut stage,&mut app,a,b);
    }
    assert_eq!(app.sheet.marks.len(),5);
    assert!(app.sheet.marks[2].filled);
    assert_eq!(app.sheet.marks[3].area().w,193.);
    assert_eq!(app.sheet.marks[3].tool,Tool::Measure);
    stage.key(&mut app,VK_NEXT,true);
    assert_eq!(app.selected,Some(3));
    assert_eq!(app.sheet.marks[3].tool,Tool::Arrow);
    app.select(2);
    stage.key(&mut app,VK_DELETE,false);
    stage.key(&mut app,VK_F,false);
    stage.point(&mut app,0.,0.);
    snap(&stage,"annotate-focus");
}

#[test]
#[ignore="Local benchmark using synthetic 4K pixels"]
fn blur_cost(){
    let mut shot=Shot{width:3840,height:2160,pixels:vec![255;3840*2160*4]};
    for (n,p) in shot.pixels.chunks_exact_mut(4).enumerate(){
        p[0]=(n%251)as u8;
        p[1]=(n%47)as u8;
        p[2]=(n%157)as u8;
    }
    for tool in [Tool::Blur,Tool::Pixel,Tool::Cover]{
        let mut m=Mark::new(tool,(8.,10.),0,6.);
        m.stretch((3810.,2143.),false);
        let mut costs=vec![];
        for _ in 0..5{
            let start=Instant::now();
            let result=filters::apply(&shot,std::slice::from_ref(&m));
            std::hint::black_box(&result);
            costs.push(start.elapsed());
        }
        let pixels=filters::apply(&shot,std::slice::from_ref(&m));
        let check=pixels.iter().enumerate().map(|(n,&v)| (n as u64+1)* v as u64).sum::<u64>();
        costs.sort();
        println!("4K {tool:?} median {:?}, check {check}",costs[2]);
    }
}

#[test]
fn fast_filter_changes_never_replace_newer_masks_with_old_content() {
    let mut app = Editor::new(fixture(),"Change".into(),Config::default(),Waker::NONE);
    let mut stage=Stage::new((1200.,780.),1.).unwrap();
    stage.frame(&mut app);
    let mut blur=Mark::new(Tool::Blur,(10.,30.),0,12.);
    blur.stretch((823.,499.),false);
    app.sheet.marks.push(blur);
    stage.frame(&mut app);
    let mut cover=Mark::new(Tool::Cover,(414.,171.),0,3.);
    cover.stretch((531.,272.),false);
    app.sheet.marks.push(cover);
    for _ in 0..7 {
        app.sheet.marks[1].move_by((1.,1.));
        stage.frame(&mut app);
        let (w,_,pixels)=stage.read().unwrap();
        let n=4*((161+200)*w as usize+258+500);
        assert_eq!(&pixels[n..n+4],&[14,14,14,255]);
        if !app.preview.matches(&app.sheet) {
            assert!(app.preview.cached(&app.sheet).is_none());
            assert!(app.preview.sample(&app.sheet,&app.source).is_none());
        }
    }
    let start=Instant::now();
    while !app.preview.matches(&app.sheet){
        assert!(start.elapsed().as_secs()<15);
        std::thread::sleep(std::time::Duration::from_millis(12));
        stage.frame(&mut app);
    }
    let ready=app.preview.cached(&app.sheet).unwrap();
    let reference=filters::apply(&app.source,&app.sheet.marks);
    assert_eq!(ready.as_slice(),reference.as_ref());
    let exported=app.sheet.render_image(&app.source,100,false,Some(&ready)).unwrap();
    assert_eq!(exported.pixels,app.sheet.render(&app.source,100).unwrap().pixels);
    app.sheet.marks.clear();
    stage.frame(&mut app);
    assert!(app.preview.cached(&app.sheet).is_none());
    assert_eq!(app.preview.sample(&app.sheet,&app.source),Some(app.source.pixels.as_slice()));
}

#[test]
fn a_custom_hex_colour_is_one_undo_step_and_escape_keeps_the_selection() {
    if std::env::var_os("REPLAY_RENDER_RU").is_some(){i18n::set(config::Lang::Ru);}
    let mut app = Editor::new(fixture(),"Orbit".into(),Config::default(),Waker::NONE);
    let mut stage=Stage::new((1200.,780.),1.).unwrap();
    stage.frame(&mut app);
    drag(&mut stage,&mut app,(746.,316.),(896.,199.));
    let original=app.sheet.clone();
    stage.click(&mut app,307.,68.);
    assert!(stage.state.has_popup());
    stage.click(&mut app,359.,130.);
    stage.key(&mut app,VK_A,true);
    stage.input.text="#249AE9".to_string();
    stage.frame(&mut app);
    stage.point(&mut app,405.,268.);
    snap(&stage,"palette");
    assert_eq!(app.sheet,original);
    stage.key(&mut app,VK_RETURN,false);
    assert!(!stage.state.has_popup());
    assert_eq!(app.sheet.marks[0].colour,0x249ae9);
    stage.click(&mut app,307.,68.);
    stage.click(&mut app,365.,217.);
    stage.key(&mut app,VK_ESCAPE,false);
    assert_eq!(app.selected,Some(0));
    assert_eq!(app.sheet.marks[0].colour,0x249ae9);
    stage.key(&mut app,VK_Z,true);
    assert_eq!(app.sheet,original);
    stage.key(&mut app,VK_Y,true);
    assert_eq!(app.sheet.marks[0].colour,0x249ae9);
}
