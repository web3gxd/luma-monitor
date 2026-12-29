use super::*;
#[cfg(windows)]
use crate::studio::Action as P;

struct Column {
    x: f32,
    y: f32,
    w: f32,
}
impl Column {
    fn row(&mut self, h: f32) -> Rect {
        let r = rect(self.x, self.y, self.w, h);
        self.y += h + 6.;
        r
    }
}
fn part(r: Rect, i: usize, n: usize) -> Rect {
    let step = (r.width() + 6.) / n as f32;
    rect(r.left() + i as f32 * step, r.top(), step - 6., r.height())
}

impl Ui<'_, '_> {
    pub(super) fn menu(&mut self, page: Page) {
        let safe = self.m.screen.safe_area().shrink(8.);
        let width = (safe.width() - 4.).min(500.);
        let height = safe.height().min(match page {
            Page::Library | Page::Unsaved | Page::Conflicts => 249.,
            Page::Media => 260. + self.m.media.takes.len() as f32 * 51.,
            Page::Sources => {
                if self.m.camera.keyboard || self.m.camera.info {
                    769.
                } else {
                    455. + (self.p.cameras.len() + self.m.camera.inputs.len()) as f32 * 49.
                }
            }
            Page::Tools(Tab::Color) => 495.,
            Page::Tools(Tab::Power) => 620.,
            _ => 770.,
        });
        let r = Rect::from_center_size(safe.center(), vec2(width, height));
        self.map.panel = Some(r);
        self.map.controls.clear();
        self.map.tooltip = None;
        self.g.fill(self.b, 0, alpha(Color32::BLACK, 135));
        self.hit(self.b, A::Close, "");
        self.hit(r, A::Ignore, "");
        self.g.fill(r, 17, rgb(24, 27, 30));
        self.g.outline(r, 17, 1., rgb(65, 69, 72));
        let header = rect(r.left() + 18., r.top() + 7., r.width() - 36., 42.);
        let title = match page {
            Page::Tools(_) => "Монитор",
            Page::Controls => "Управление Sony",
            Page::Sources => "Подключение",
            Page::Media => "Медиа",
            Page::PhotoOptions => "Съёмка и отбор",
            Page::Library => "Открыть фотографии",
            Page::Unsaved => "Сохранить отбор?",
            Page::Conflicts => "Отбор изменился",
        };
        self.g.text(
            header.left_center(),
            Align2::LEFT_CENTER,
            title,
            Strong,
            18.,
            INK,
        );
        self.button(
            rect(header.right() - 32., header.top() + 1., 38., 38.),
            A::Close,
            "close",
            "",
            Plain,
        );
        let mut y = header.bottom() + 7.;
        if let Page::Tools(tab) = page {
            let tabs = rect(header.left(), y, header.width(), 37.);
            for (i, (t, label)) in [
                (Tab::Frame, "Кадр"),
                (Tab::Light, "Свет"),
                (Tab::Color, "Цвет"),
                (Tab::Power, "Ресурсы"),
            ]
            .into_iter()
            .enumerate()
            {
                self.button(
                    part(tabs, i, 4),
                    A::Open(Page::Tools(t)),
                    "",
                    label,
                    Style::tile(tab == t),
                );
            }
            y += 46.;
        }
        let body = rect(header.left(), y, header.width(), r.bottom() - y - 13.);
        self.g.clip = body;
        let mut c = Column {
            x: body.left(),
            y: y - self.m.scroll,
            w: body.width(),
        };
        match page {
            Page::Tools(tab) => self.tools(&mut c, tab),
            Page::Sources => self.sources(&mut c),
            Page::Controls => self.camera(&mut c),
            Page::Media => self.media(&mut c),
            #[cfg(windows)]
            Page::PhotoOptions => self.photo_tools(&mut c),
            #[cfg(windows)]
            Page::Library => {
                self.para(
                    &mut c,
                    "Открой папку для съёмки по кабелю или выбери отдельные фотографии для отбора.",
                );
                self.button(
                    c.row(44.),
                    A::Photo(P::Folder),
                    "folder",
                    "Выбрать папку",
                    Main,
                );
                self.button(
                    c.row(44.),
                    A::Photo(P::Selection),
                    "camera",
                    "Выбрать файлы",
                    Field,
                );
            }
            #[cfg(windows)]
            Page::Conflicts => {
                let n = self.m.studio.conflicts().len();
                self.para(&mut c,&format!("Изменены или недоступны файлы · {n}. Можно убрать только спорные отметки из LUMA. Остальной отбор и файлы на диске сохранятся."));
                self.button(
                    c.row(42.),
                    A::Photo(P::ReloadConflicts),
                    "",
                    "Принять изменения с диска",
                    Main,
                );
                self.button(c.row(40.), A::Photo(P::Cancel), "", "Отмена", Plain);
            }
            #[cfg(windows)]
            Page::Unsaved => {
                self.para(&mut c,"Оценки и флаги ещё не записаны рядом с ARW. Исходные фотографии останутся без изменений.");
                self.button(c.row(42.), A::Photo(P::Apply), "save", "Записать XMP", Main);
                let row = c.row(40.);
                self.button(part(row, 0, 2), A::Photo(P::Cancel), "", "Отмена", Field);
                self.button(
                    part(row, 1, 2),
                    A::Photo(P::Discard),
                    "",
                    "Не сохранять",
                    Plain,
                );
            }
            #[cfg(not(windows))]
            _ => {}
        }
        self.g.clip = self.b;
        self.map.scroll = (c.y + self.m.scroll - body.bottom() + 2.).max(0.);
        self.scrollbar(body, self.m.scroll, self.map.scroll);
    }
    fn scrollbar(&mut self, body: Rect, y: f32, max: f32) {
        if max < 1. {
            return;
        }
        let h = (body.height().powi(2) / (max + body.height())).max(18.);
        let at = body.top() + y.min(max) / max * (body.height() - h);
        self.g
            .fill(rect(body.right() + 6., at, 3., h), 2, alpha(INK, 74));
    }
    fn para(&mut self, c: &mut Column, text: &str) {
        if text.is_empty() {
            return;
        }
        c.y += 4.;
        let h = self
            .g
            .paragraph(pos2(c.x + 1., c.y), c.w - 3., text, 13., DIM);
        c.y += h + 12.;
    }
    fn title(&mut self, c: &mut Column, text: &str) {
        let r = c.row(28.);
        self.g
            .text(r.left_center(), Align2::LEFT_CENTER, text, Strong, 14., INK);
    }
    fn check(&mut self, r: Rect, k: Key, label: &str) {
        let on = self.p.on(k);
        let color = if on { LIME } else { rgb(87, 92, 96) };
        let x = r.left();
        let y = r.center().y;
        self.g.fill(rect(x, y - 9., 32., 18.), 9, color);
        self.g.circle(
            pos2(x + if on { 23. } else { 9. }, y),
            6.5,
            if on { DARK } else { INK },
        );
        self.g.fit_text(
            rect(x + 42., r.top(), r.width() - 44., r.height()),
            Align2::LEFT_CENTER,
            label,
            Body,
            13.5,
            INK,
        );
        self.hit(r, A::Toggle(k), label);
    }
    fn option(&mut self, c: &mut Column, k: Key, label: &str, flag: Option<Key>) {
        let r = c.row(40.);
        let w = (r.width() * 0.49).min(221.);
        let left = rect(r.left(), r.top(), r.width() - w - 4., r.height());
        if let Some(key) = flag {
            self.check(left, key, label);
        } else {
            self.g
                .fit_text(left, Align2::LEFT_CENTER, label, Body, 13.5, INK);
        }
        self.dropdown(
            rect(r.right() - w, r.top() + 2., w, 36.),
            Choice(k),
            self.p.label(k),
            Field,
        );
    }
    fn slider(&mut self, c: &mut Column, k: Key, label: &str, flag: Key) {
        let r = c.row(40.);
        let w = (r.width() * 0.39).min(164.);
        self.check(
            rect(r.left(), r.top(), r.width() - w - 39., r.height()),
            flag,
            label,
        );
        let v = self.p.get(k);
        self.g.text(
            pos2(r.right() - w - 7., r.center().y),
            Align2::RIGHT_CENTER,
            &format!("{v}%"),
            Mono,
            12.,
            LIME,
        );
        let link = rect(r.right() - w + 5., r.top(), w - 11., r.height());
        self.hit(link, A::Slider(k), label);
        let (min, max, _) = k.bounds();
        let pos =
            link.left_center() + vec2(link.width() * (v - min) as f32 / (max - min) as f32, 0.);
        self.g.fill(
            rect(link.left(), pos.y - 2., link.width(), 4.),
            2,
            rgb(64, 68, 71),
        );
        self.g.fill(
            rect(link.left(), pos.y - 2., pos.x - link.left(), 4.),
            2,
            LIME,
        );
        self.g.circle(pos, 6., LIME);
    }
    fn tools(&mut self, c: &mut Column, tab: Tab) {
        use Key::*;
        match tab {
            Tab::Frame => {
                if self.m.screen.mobile {
                    let rec = self.m.media.recording;
                    let row = c.row(42.);
                    self.button(
                        part(row, 0, 2),
                        if rec { A::StopPreview } else { A::Record },
                        if rec { "stop" } else { "rec" },
                        if rec {
                            "Остановить"
                        } else {
                            "Запись превью"
                        },
                        self.local_style(),
                    );
                    self.button(
                        part(row, 1, 2),
                        A::Mic,
                        if self.m.media.mic { "mic" } else { "mute" },
                        "Микрофон",
                        Style::tile(self.m.media.mic).enabled(self.m.can_configure_rec()),
                    );
                    for group in [
                        [
                            (
                                A::Freeze,
                                "pause",
                                "Стоп-кадр",
                                Style::tile(self.m.frozen).enabled(self.m.can_freeze()),
                            ),
                            (
                                A::Inspect,
                                "cross",
                                "Инспектор",
                                Style::tile(self.m.inspector),
                            ),
                        ],
                        [
                            (
                                A::Still,
                                "save",
                                "Сохранить",
                                Field.enabled(self.m.can_still()),
                            ),
                            (A::Clean, "monitor", "Clean Feed", Field),
                        ],
                    ] {
                        let z = c.row(39.);
                        for (i, (a, ico, title, style)) in group.into_iter().enumerate() {
                            self.button(part(z, i, 2), a, ico, title, style);
                        }
                    }
                    self.option(c, Layout, "Раскладка", None);
                }
                self.option(c, Lines, "Сетка", Some(Grid));
                self.option(c, Center, "Центр кадра", None);
                self.slider(c, SafeSize, "Safe zone", Safe);
                self.check(c.row(38.), Crop, "Обрезать видоискатель по safe zone");
                self.para(
                    c,
                    "Процент задаёт видимую долю ширины и высоты. Файлы останутся полными.",
                );
                self.option(c, Mask, "Рамка", None);
                self.option(c, Squeeze, "Анаморфот", None);
                self.check(c.row(38.), Mirror, "Зеркало");
                self.check(c.row(38.), Osd, "Сведения камеры");
            }
            Tab::Light => {
                self.title(c, "S-Log2 · ITU709 Matrix");
                self.option(c, Curve, "Моя проявка", Some(Log));
                let row = c.row(52.);
                for (i, (label, val)) in [
                    ("Contrast", "1.300"),
                    ("Pivot", "0.335"),
                    ("Sat", "×1.22"),
                    ("Цель EV", "+0.3"),
                ]
                .into_iter()
                .enumerate()
                {
                    let r = part(row, i, 4);
                    self.g.fill(r, 7, alpha(DARK, 167));
                    self.g.text(
                        r.center() - vec2(0., 10.),
                        Align2::CENTER_CENTER,
                        label,
                        Body,
                        11.,
                        DIM,
                    );
                    self.g.text(
                        r.center() + vec2(0., 9.),
                        Align2::CENTER_CENTER,
                        val,
                        Mono,
                        13.,
                        LIME,
                    );
                }
                self.para(c,"Resolve 33³ воспроизводит цвет из твоего экспорта. +0,3 EV служит ориентиром для съёмки. Яркость превью остаётся прежней.");
                self.slider(c, Hi, "Света", White);
                self.slider(c, Lo, "Тени", Black);
                self.check(c.row(38.), Clip, "Показывать клиппинг");
                self.title(c, "Экспозиция и резкость");
                self.slider(c, Threshold, "Зебра от", Zebra);
                self.slider(c, Sensitivity, "Пикинг", Peak);
                self.option(c, Tint, "Цвет контура", None);
                self.check(c.row(38.), False, "False color");
            }
            Tab::Color => {
                self.title(c, "Цвет и наложение");
                self.button(
                    c.row(43.),
                    A::Browse(Browse::Cube),
                    "cube",
                    if self.m.has_lut {
                        "Заменить 3D LUT · .cube"
                    } else {
                        "Загрузить 3D LUT · .cube"
                    },
                    Field,
                );
                if self.m.has_lut {
                    self.para(c, &self.m.lut_name);
                }
                self.slider(c, Amount, "Сила LUT", Lut);
                self.slider(c, KeyLevel, "Хромакей · зелёный", Chroma);
                self.button(
                    c.row(43.),
                    A::Browse(Browse::Reference),
                    "layers",
                    if self.m.has_reference {
                        "Заменить референс"
                    } else {
                        "Открыть фон или референс"
                    },
                    Field,
                );
                self.slider(c, Opacity, "Наложение", Overlay);
            }
            Tab::Power => {
                self.option(c, Power, "Профиль", None);
                let b = self.p.budget();
                self.para(c,&format!("До {} кадров/с · графики {} Гц. Пикинг на каждом кадре. Расчёт скрытых графиков отключён.",b.fps,1000/b.scope.as_millis()));
                self.para(
                    c,
                    if self.m.metrics.is_empty() {
                        "Замер на живом видео. Время отправки кадра не включает ожидание GPU."
                    } else {
                        &self.m.metrics
                    },
                );
                self.button(
                    c.row(42.),
                    A::Measure,
                    "peak",
                    if self.m.measuring {
                        "Завершить замер"
                    } else {
                        "Замерить 10 секунд"
                    },
                    Field,
                );
                if self.m.screen.mobile {
                    self.check(c.row(38.), Awake, "Не гасить экран");
                }
                self.para(c,"Пикинг, зебра и скопы учитывают проявку и LUT. Клиппинг показывает пороги яркости превью. Файлы сохраняются без обработки.");
                self.button(c.row(40.), A::Reset, "", "Сбросить ассистенты", Field);
                self.para(c, crate::BUILD_LABEL);
            }
        }
    }
    fn sources(&mut self, c: &mut Column) {
        let cam = &self.m.camera;
        if !cam.keyboard && !self.p.cameras.is_empty() {
            self.title(c, "Мои камеры");
            for (i, endpoint) in self.p.cameras.iter().enumerate() {
                let r = c.row(41.);
                self.button(
                    rect(r.left(), r.top(), r.width() - 48., 41.),
                    A::Source(endpoint.clone()),
                    "connect",
                    &format!("ZV-E10 · {}", endpoint.title()),
                    Field.enabled(!cam.connecting),
                );
                self.button(
                    rect(r.right() - 42., r.top(), 42., 41.),
                    A::Delete(i),
                    "close",
                    "",
                    Plain,
                );
            }
        }
        self.para(c, &cam.hint);
        if cam.online || cam.connecting {
            self.button(
                c.row(42.),
                A::Disconnect,
                "",
                if cam.connecting {
                    "Отменить подключение"
                } else {
                    "Отключить Sony"
                },
                Field,
            );
        }
        if !cam.keyboard {
            self.button(
                c.row(44.),
                A::Source(Endpoint::Usb),
                "usb",
                "Подключить по USB",
                Main.enabled(!cam.connecting),
            );
        }
        let ip = c.row(44.);
        let input = rect(ip.left(), ip.top(), ip.width() - 112., 44.);
        let mut address = cam.ip.clone();
        if cam.keyboard && !cam.ip_all {
            address.insert(cam.ip_cursor.min(address.len()), '|');
        }
        self.button(
            input,
            A::Ip,
            "",
            if address.is_empty() {
                "IP или автопоиск"
            } else {
                &address
            },
            if cam.keyboard { On } else { Field },
        );
        if cam.keyboard && cam.ip_all {
            self.g.outline(input, 6, 2., INK);
        }
        self.button(
            rect(ip.right() - 105., ip.top(), 105., 44.),
            A::Wifi,
            "wifi",
            "Wi-Fi",
            Field.enabled(!cam.connecting),
        );
        if cam.keyboard {
            for group in ["1234", "5678", "90.⌫"] {
                let r = c.row(38.);
                for (i, ch) in group.chars().enumerate() {
                    self.button(part(r, i, 4), A::IpKey(ch), "", &ch.to_string(), Field);
                }
            }
        }
        self.button(c.row(35.), A::Direct, "", "Подставить 192.168.122.1", Plain);
        self.button(
            c.row(38.),
            A::Info,
            "tune",
            "Настройка камеры",
            Style::on(cam.info),
        );
        if cam.info {
            self.para(c,"На ZV-E10 отключи подключение к смартфону и включи Сеть → PC Remote. Выбери способ подключения на камере.");
            self.para(c,"Для Wi-Fi Direct подключись к сети Sony. Через роутер при первом запуске открой Pairing на камере.");
        }
        self.para(
            c,
            "Для съёмки на карту выбери Camera Only. Для передачи фото на компьютер — PC + Camera. При PC Only снимок можно потерять.",
        );
        let allow_input = !self.m.media.recording && !self.m.media.changing;
        self.button(
            c.row(43.),
            A::Devices,
            "monitor",
            "USB Streaming / HDMI-захват",
            Field.enabled(allow_input),
        );
        for (i, (_, name)) in cam.inputs.iter().enumerate() {
            self.button(
                c.row(40.),
                A::VideoInput(i),
                "camera",
                name,
                Field.enabled(allow_input),
            );
        }
    }
    fn media(&mut self, c: &mut Column) {
        self.button(
            c.row(44.),
            A::Browse(Browse::Media),
            "folder",
            "Открыть фото или видео",
            Main,
        );
        self.button(c.row(42.), A::Demo, "mountain", "Демо · Grand Teton", Field);
        self.para(
            c,
            "Записи этой сессии доступны ниже. Сохранённые файлы можно открыть из загрузок.",
        );
        for (i, take) in self.m.media.takes.iter().enumerate() {
            let r = c.row(43.);
            self.button(
                rect(r.left(), r.top(), r.width() - 51., 43.),
                A::Take(i),
                "play",
                &format!("{}  ·  {:.1} МБ", take.name, take.bytes as f64 / 1048576.),
                Field,
            );
            self.button(
                rect(r.right() - 45., r.top(), 45., 43.),
                A::Export(i),
                "save",
                "",
                Style::tile(take.pending).enabled(!self.m.media.saving),
            );
        }
    }
    fn camera(&mut self, c: &mut Column) {
        let cam = &self.m.camera;
        if !cam.online || cam.status_stale {
            self.para(
                c,
                "Жду данные Sony. Управление вернётся после обновления статуса.",
            );
            return;
        }
        let s = &cam.status;
        let mut state = format!("ZV-E10   ·   {}", cam.battery());
        if s.dest == 1 {
            state.push_str(" · PC Only! Фото могут потеряться.");
        }
        if s.touch == 1 {
            state.push_str(" · Фокус по касанию доступен");
        }
        self.para(c, &state);
        let row = c.row(42.);
        for (i, (cmd, label)) in [
            ("af", "AF"),
            ("cancel", "Отмена AF"),
            (
                if self.m.photo() && s.dest == 16 {
                    "sd"
                } else {
                    "photo"
                },
                if self.m.photo() && s.dest == 17 {
                    "Папка + SD"
                } else {
                    "Фото на SD"
                },
            ),
        ]
        .into_iter()
        .enumerate()
        {
            self.button(
                part(row, i, 3),
                A::Command(cmd),
                "",
                label,
                Field.enabled(
                    !cam.busy
                        && match cmd {
                            "sd" => self.m.card_check().is_ok(),
                            "photo" => self.m.shutter_check().is_ok(),
                            _ => true,
                        },
                ),
            );
        }
        for (label, list) in [
            (
                "MF",
                &[
                    ("mf:-3", "−−"),
                    ("mf:-1", "−"),
                    ("mf:1", "+"),
                    ("mf:3", "++"),
                ][..],
            ),
            ("Power Zoom", &[("zoom:-1", "W"), ("zoom:1", "T")][..]),
        ] {
            let z = c.row(40.);
            let n = list.len() + 1;
            for (i, &(cmd, name)) in list.iter().enumerate() {
                self.button(
                    part(z, i + usize::from(i >= n / 2), n),
                    A::Command(cmd),
                    "",
                    name,
                    Field.enabled(!cam.busy),
                );
            }
            self.g
                .text(z.center(), Align2::CENTER_CENTER, label, Strong, 13., INK);
        }
        for (key, label) in PARAMS {
            if let Some(v) = s.settings.get(key) {
                let z = c.row(39.);
                self.g
                    .text(z.left_center(), Align2::LEFT_CENTER, label, Body, 13.5, INK);
                self.dropdown(
                    rect(z.center().x - 6., z.top(), z.width() * 0.5 + 6., 39.),
                    Camera(key),
                    &format_value(key, v.value),
                    Field.enabled(!v.choices.is_empty() && !cam.busy),
                );
            }
        }
        self.para(c,"Серые параметры заблокированы камерой. Фокус по касанию зависит от режима Sony. Для MF выбери ручную фокусировку, для зума нужен совместимый объектив.");
    }
    #[cfg(windows)]
    fn photo_tools(&mut self, c: &mut Column) {
        use Key::*;
        self.title(c, "Съёмка на компьютер");
        self.para(c,"На Sony выбери режим фото, RAW & JPEG и PC Remote по USB. В PC Remote укажи PC + Camera, RAW+J PC Save Img → RAW & JPEG и PC Save Image Size → Original.");
        self.para(
            c,
            "Выбери папку и подключи Sony. Чтобы смотреть уже отснятое, достаточно открыть папку.",
        );
        self.option(c, Charts, "Скопы", None);
        self.option(c, Limits, "Мигание", None);
        self.check(c.row(38.), Quick, "Быстрый отбор · XMP и следующий кадр");
        self.check(c.row(38.), Advance, "После оценки перейти дальше");
        self.check(c.row(38.), Keep, "Сохранять зум между кадрами");
        self.para(c,"При увеличении, отборе и ручном просмотре таймер останавливается. L возвращает эфир. Колесо меняет масштаб, двойной клик переключает 1:1. Tab скрывает панели.");
        self.para(c,"← → листают. P выбрать, X отклонить, U очистить флаг. 0–5 звёзд. Ctrl+S записывает XMP для ARW. В быстром режиме каждая отметка сохраняется сразу. В Lightroom Classic выбери ARW и вызови «Отбор LUMA» в меню дополнительных модулей.");
    }
    pub(super) fn picker(&mut self, sel: Selector) {
        let (len, selected) = self.m.choices(sel);
        let safe = self.m.screen.safe_area().shrink(14.);
        let h = (len as f32 * 43. + 18.).min(safe.height());
        let w = safe.width().min(304.);
        let anchor = self
            .map
            .controls
            .iter()
            .find(|h| h.action == A::Select(sel))
            .map_or(safe.center(), |h| h.rect.center());
        let r = rect(
            (anchor.x - w * 0.5).clamp(safe.left(), (safe.right() - w).max(safe.left())),
            (anchor.y - h * 0.5).clamp(safe.top(), (safe.bottom() - h).max(safe.top())),
            w,
            h,
        );
        self.map.controls.clear();
        self.map.tooltip = None;
        self.hit(self.b, A::Dismiss, "");
        self.g.fill(self.b, 0, alpha(Color32::BLACK, 97));
        self.g.fill(r, 12, BG);
        self.g.outline(r, 12, 1., rgb(69, 75, 79));
        let body = r.shrink(8.);
        self.g.clip = body;
        self.map.list_scroll = (len as f32 * 43. - body.height()).max(0.);
        let offset = self.m.list_scroll.min(self.map.list_scroll);
        let start = (offset / 43.).floor() as usize;
        let end = (((offset + body.height()) / 43.).ceil() as usize).min(len);
        for i in start..end {
            let item = rect(
                body.left(),
                body.top() + i as f32 * 43. - offset,
                body.width(),
                40.,
            );
            let Some(a) = self.m.choice(sel, i) else {
                continue;
            };
            let label = match &a {
                A::Set(k, n) => k.choices()[*n as usize].to_owned(),
                A::SetParam(k, v) => format_value(k, *v),
                _ => continue,
            };
            let focus = self.m.key_choice.as_ref() == Some(&a);
            self.button(item, a, "", &label, Style::on(selected == Some(i)));
            if focus {
                self.g.outline(item.shrink(1.), 8, 1., LIME);
            }
        }
        self.g.clip = self.b;
        self.scrollbar(body, offset, self.map.list_scroll);
    }
}
