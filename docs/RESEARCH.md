# Внешний монитор для Sony ZV-E10 первого поколения

25 декабря 2026 года. Здесь собраны документация производителей и результаты сторонних испытаний. Камеру владельца для этой проверки не подключали. Состояние сборок описано в [README](../README.md).

**Для съёмки с дистанционным управлением основной режим — PC Remote.** Sony перечисляет обе версии ZV-E10 в [Camera Remote Command](https://support.d-imaging.sony.co.jp/app/cameraremotecommand/en/index.html). В списке [Camera Remote SDK](https://support.d-imaging.sony.co.jp/app/sdk/en/index.html) из этой пары есть только ZV-E10M2. Для первой версии есть смысл работать с PTP и расширениями Sony SDIO. Доступность каждой настройки зависит от текущего режима камеры, прошивки и объектива.

## Что умеет Monitor+

По [сравнению тарифов](https://monitorplus.cc/) в бесплатную версию входят Live View, дистанционное управление и обычная гистограмма. В [описании Android-версии](https://play.google.com/store/apps/details?id=com.uhi.monitorplusflutter.gstore) к управлению отнесены выдержка, диафрагма, ISO и баланс белого.

| Возможность Pro | Что получает оператор |
|---|---|
| Фокус | Видит область AF, меняет её касанием, подсвечивает резкие контуры, увеличивает участок кадра в Inspector, переводит фокус через Focus Puller. Возможна работа с [пультом Tilta Nucleus](https://monitorplus.cc/docs/general/connecting-to-tilta-nucleus-hand-unit/). |
| Экспозиция и цвет | RGB-гистограмма, зебра, ложные цвета, осциллограмма яркости, вектороскоп и предпросмотр с LUT. |
| Композиция | Направляющие, коррекция сжатия анаморфотной оптики, отражение картинки, хромакей, наложение эталонного кадра, отображение OSD и блокировка экрана. |
| Просмотр дублей | Приложение может записать превью со звуком с телефона и воспроизвести его. Разрешение такой копии ограничено сигналом Live View. Исходный ролик камера записывает отдельно на карту. |
| Другие устройства | Расширение Apple Watch относится к iOS. На Android и iPadOS доступны [UVC и Duplex](https://monitorplus.cc/docs/general/connecting-to-uvc-capture-card/). В Duplex видео поступает с карты захвата, а команды идут по отдельному соединению с камерой. |

[Таблица совместимости Monitor+](https://monitorplus.cc/docs/general/camera-compatibility-and-capability/) подтверждает для ZV-E10 кабель, Wi-Fi, Live View, настройки съёмки, статус камеры и управление точкой AF или трекингом. **Доступ к содержимому карты у первой ZV-E10 отмечен как недоступный**, у ZV-E10 II он есть. В [истории Android-версии](https://monitorplus.cc/docs/general/changelog/android/) также упомянуты таймкод, виртуальные кнопки, загрузка LUT в совместимую камеру, операции с файлами и форматирование. Этот журнал охватывает разные модели и не подтверждает каждую функцию на первой ZV-E10.

## Какой сигнал даёт камера

| Режим | Подключение и ограничения |
|---|---|
| [PC Remote по USB](https://helpguide.sony.net/ilc/2070/v1/en/contents/TP0002392805.html) | Отключить Smartphone Connection, включить PC Remote, выбрать USB. Для Android нужны USB Host/OTG и кабель передачи данных. При обрывах [Monitor+ рекомендует отключить питание камеры от телефона](https://monitorplus.cc/docs/general/connecting-to-your-camera/wired-connection-android/). Для Windows есть штатный [интерфейс WIA](https://learn.microsoft.com/en-us/windows-hardware/drivers/image/vendor-extended-commands). |
| [PC Remote по Wi-Fi](https://helpguide.sony.net/ilc/2070/v1/en/contents/TP0002392805.html) | В Direct камера создаёт сеть. В Access Point клиент и камера подключаются к одному роутеру, первое сопряжение подтверждают на камере. PTP/IP использует два TCP-соединения на порту 15740 для команд и событий. |
| [USB Streaming](https://helpguide.sony.net/ilc/2070/v1/en/contents/TP1000201566.html) | Встроенная веб-камера выдаёт MJPEG 1280×720 при 25 или 30 кадрах/с и стерео PCM 48 кГц, 16 бит. Sony отключает PC Remote, Smartphone Connect и запись видео в самой камере. Для одновременного управления и захвата через HDMI нужна отдельная проверка конкретной связки. |
| [Mass Storage или MTP](https://helpguide.sony.net/ilc/2070/v1/en/contents/TP0001117083.html) | Для передачи файлов по USB отключают обе функции дистанционного управления. |

### GitHub и проверяемые детали

| Проект и лицензия | Что можно проверить по исходникам или отчёту автора |
|---|---|
| [Tether Studio](https://github.com/moheshmohan/tether-studio) · [MIT](https://github.com/moheshmohan/tether-studio/blob/main/LICENSE) | Приложение для macOS. В [PROTOCOL.md](https://github.com/moheshmohan/tether-studio/blob/main/docs/PROTOCOL.md) описаны обмен пакетами, запись, фокус, зум, переключение на чтение карты и замеры на одной ZV-E10 с прошивкой 2.03, PAL. |
| [libgphoto2](https://github.com/gphoto/libgphoto2) · [LGPL-2.1](https://github.com/gphoto/libgphoto2/blob/master/COPYING) | В [драйвере PTP](https://github.com/gphoto/libgphoto2/blob/master/camlibs/ptp2/library.c#L1393) разные идентификаторы для управления (`054C:0D97`) и MTP (`054C:0DE3`). [Чтение превью](https://github.com/gphoto/libgphoto2/blob/master/camlibs/ptp2/library.c#L4075) учитывает смещение JPEG и временное отсутствие следующего кадра. |
| [AlphaWire](https://github.com/watsonmw/alphawire) · [MIT](https://github.com/watsonmw/alphawire/blob/main/LICENSE) | Есть [Windows WIA](https://github.com/watsonmw/alphawire/blob/main/src/aw/platform/windows/aw-backend-wia.c) и [разбор свойств SDIO 300](https://github.com/watsonmw/alphawire/blob/main/src/aw/aw-control.c#L4670). Это общий код для Sony Alpha. |
| [Исследование Monitor & Control](https://github.com/peiyuanix/zv-e10-monitor-control-patcher) · [MIT](https://github.com/peiyuanix/zv-e10-monitor-control-patcher/blob/master/LICENSE) | [Испытания на Android 16](https://github.com/peiyuanix/zv-e10-monitor-control-patcher/blob/master/docs/en/04-status.md) подтверждают размеры кадра и задержку появления Live View. Отмечены ограничения фокусировки. Monitor & Control — отдельное приложение Sony. |
| [Исследование Creators’ App](https://github.com/peiyuanix/zv-e10-creators-app-patcher) · [MIT](https://github.com/peiyuanix/zv-e10-creators-app-patcher/blob/master/LICENSE) | [Описание протокола](https://github.com/peiyuanix/zv-e10-creators-app-patcher/blob/master/docs/en/01-how-it-works.md) разделяет сеансы управления и передачи файлов, описывает HTTP-превью. Лицензии двух проектов peiyuanix относятся к их собственным материалам. |
| [SonyAlphaUSB](https://github.com/pixeltris/SonyAlphaUSB) · лицензия не указана | Дополнительный пример WIA на Windows. В репозитории нет подтверждения испытаний на ZV-E10. |

### Где результаты расходятся

- **Качество и скорость.** В [замерах Tether Studio](https://github.com/moheshmohan/tether-studio/blob/main/docs/PROTOCOL.md#13-measured-speeds) по USB получено 25 кадров/с при 640×360 и 1024×576. Через роутер получалось около 10 и 5–7 кадров/с соответственно. Это результаты одного стенда. Для Wi-Fi автор читал JPEG через `GetObject(0xFFFFC002)`. Исследование Creators’ App описывает ещё один путь через HTTP на порту 60152. Переносить замеры между ними нельзя.
- **Фокус и запись.** [Проверка Tether Studio](https://github.com/moheshmohan/tether-studio/blob/main/docs/PROTOCOL.md#5-controls-button-style-commands) показала, что касание проходит при `0xD284 = 1`. В испытаниях Monitor & Control этот флаг часто был выключен. Для ручной наводки подтверждены относительные шаги. Точное возвращение к заданной дистанции требует проверки с объективом. После команды REC стоит сверить `0xD21D` с фактическим состоянием записи.
- **Карта памяти.** В PC Remote на прошивке 2.03 перечислить файлы не удалось. Получение только что снятого фото — отдельная операция. Для сохранения на карте в [Still Img. Save Dest.](https://helpguide.sony.net/ilc/2070/v1/en/contents/TP0002392805.html) выбирают **Camera Only** или **PC+Camera**. При PC Only снимок можно потерять, если клиент его не скачает.
- **Импорт по Wi-Fi.** В [эксперименте с чтением карты](https://github.com/moheshmohan/tether-studio/blob/main/docs/PROTOCOL.md#9-reading-the-card-over-phone-control) отключили PC Remote, включили управление со смартфона и подключились к сети камеры. Для чтения закрыли сеанс управления, открыли сеанс передачи содержимого и дождались появления хранилища. На время импорта управление прерывается. Параллельное чтение карты во время съёмки этим опытом не подтверждено.
