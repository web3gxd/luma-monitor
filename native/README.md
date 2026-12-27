# Нативная часть LUMA Monitor

## Рабочее ядро

`luma-core` собирается в DLL для Windows x64 и в библиотеку ARM64 для Android. Оба приложения подключаются к одним и тем же функциям через JNI. Java пока управляет окном, USB, обнаружением устройств, параметрами Sony и HTTP-потоком. PTP/IP с командами и событиями ведёт Rust. Если библиотека отсутствует, хост использует прежний транспорт. Для A/B с загруженной библиотекой есть параметр JVM `-Dluma.javaTransport=true`.

- PTP/IP не повторяет команды после тайм-аута. При потере канала событий завершается вся сессия. Закрытие прерывает чтение без ожидания блокировки команды. Для превью разбор границ JPEG возвращает срез данных. JVM получает только JPEG, обычно в повторно используемом массиве.
- Начиная с Preview 4 (ABI 2) PTP/IP принимает фото прямо в переданный через [JNI](https://docs.oracle.com/en/java/javase/17/docs/specs/jni/functions.html#GetDirectBufferAddress) буфер точного размера. WIA и PTP/IP используют одинаковые правила владения. Писатель получает только полностью принятый снимок после успешного ответа камеры. При сбое диска буфер сохраняется до повторной записи. Отключение камеры не разрешает повторное использование занятого буфера. При несовпадении ABI продолжает работать Java, функции просмотра одиночных RAW при этом недоступны.
- Windows ищет JPEG по смещениям в TIFF. На диск пишутся только отметки XMP и полученные от камеры оригиналы. Просмотр встроенного JPEG не проявляет сенсорный RAW.
- Для ARM64 сохраняем выравнивание сегментов ELF и несжатой записи APK на 16 КиБ. Упаковка таблиц релокаций использует [теги Android для API 28–29](https://android.googlesource.com/platform/ndk/%2B/ndk-r28-release/docs/BuildSystemMaintainers.md). Программа проверяет наличие совместимой библиотеки при старте.

Команды из корня репозитория в PowerShell 7. Для сборки нужны [инструменты из README](../README.md#сборка). Сценарий `build.ps1` также собирает библиотеки и копирует их в приложения.

```powershell
./native/build.ps1 -Test
cargo fmt --manifest-path native/Cargo.toml -- --check
cargo clippy --release --locked --manifest-path native/Cargo.toml --all-targets -- -D warnings
./tests/check.ps1 -JavaOnly
java -ea "-Djava.library.path=$PWD/build/native" "-Dluma.requireNative=true" -Xms24m -Xmx112m -cp build/tests dev.luma.monitor.PhotoTransferBenchmark 64 8
java -ea "-Djava.library.path=$PWD/build/native" -Xms24m -Xmx112m -cp build/tests dev.luma.monitor.WiaPhotoBenchmark 64
java -ea "-XX:MaxDirectMemorySize=96m" -cp build/tests dev.luma.monitor.PhotoTest --direct-memory
java -ea "-Dluma.disableNative=true" -Xms24m -Xmx112m -cp build/tests dev.luma.monitor.PhotoTransferBenchmark 64
```

Запускай проверки с действительными параметрами JVM в кавычках, если оболочка интерпретирует точки в именах. Для сравнения памяти нужен новый процесс на каждый прогон. `PhotoTransferBenchmark` проверяет каждый байт на приёме. Его результат включает тестовую отправку с той же машины. Переключение на Java не меняет USB-драйвер.

## Экспериментальный рендер

Отдельный проект `gpu` содержит Rust, [wgpu](https://wgpu.rs/) и WGSL. Его зависимости не входят в пакет приложения. Для телефона выбран Vulkan, для Windows доступны DirectX 12 и Vulkan. В тесте нет окна, камеры, микрофона и JVM. Он измеряет конкретные операции без задержки матрицы Sony, USB, Wi-Fi, оконного композитора и экрана.

```powershell
./native/build.ps1 -Gpu -Test
python -B tests/native_frames.py build/gpu-qa
./native/gpu/target/release/luma-render.exe dx12 build/gpu-qa 72
./native/gpu/target/release/luma-render.exe vulkan build/gpu-qa 72
```

Сценарий создаёт одно и то же изображение 1024 × 576 из комплектной фотографии, таблицу 33³ и сетку из 4 416 цветов. Доступную локально контрольную таблицу Resolve можно проверить командой `python -B tests/native_frames.py build/gpu-qa --check <экспорт.png>`. На телефоне тест таблицы сравнивает результат на ПК. Исходный экспорт остаётся на ПК.

- `gpu_ms` и `gpu_p95_ms` относятся к одному проходу отрисовки или вычислений. `histogram` и `histogram_wave` измеряют только обновление соответствующих данных. В `peak_wave` и `upload_peak_wave` графики обновляются раз в шесть кадров, время их расчёта входит в `wall_ms`.
- `submit_ms` измеряет подготовку и отправку команд, `wall_ms` включает ожидание GPU после каждой пары кадров. В вариантах JPEG также измеряется декодирование. Сравнение идёт в порядке A, B, B, A.
- В A кадр декодируется в переиспользуемый RGBA-буфер и копируется через очередь. В B [WIC](https://learn.microsoft.com/en-us/windows/win32/wic/) или [AImageDecoder](https://developer.android.com/ndk/guides/image-decoder) пишет прямо в один из двух промежуточных буферов wgpu. Копирование в текстуру остаётся. Наличие системного декодера само по себе не подтверждает аппаратное декодирование.
- CPU-эталон отдельно проверяет вывод экрана. Графики считаются по проявленному исходнику до нанесения подсветки. Все счётчики проверяются относительно данных, реально выведенных шейдером. Тестовые чтения результата на CPU нужны для сравнения, в обычный проход они не входят.

## Pixel

Следующие проверки запускаются на явно выбранном ARM64-устройстве с Android 14 или новее. Используют случайный временный каталог ADB с удалением по окончании. Первую можно запускать без APK после сборки ядра. С ключом `--apk` берётся библиотека из указанного пакета. Вторая использует исполняемый файл Vulkan из сборки `-Gpu`.

```powershell
python -B tests/device_core.py --serial <устройство> --apk "release/LUMA Monitor.apk"
python -B tests/device_core.py --serial <устройство> --gpu --iterations 72
python -B tests/device_core.py --serial <устройство> --gpu --iterations 600 --power wave
```

Для `--power` нужен Perfetto из `tests/pixel-requirements.txt`. Сценарий воспроизводит один JPEG со скоростью 30 кадров/с. Профиль `clean` включает проявку Resolve, `peak` добавляет пикинг, `wave` также обновляет гистограмму и waveform раз в шесть кадров. В `copy` те же настройки, что у `wave`, плюс дополнительная копия RGBA. От 300 до 1 020 кадров с шагом 30. Измеряется только основной участок прогона. Энергия по линиям питания относится ко всему телефону. Тест останавливается, если при проверке до или после прогона датчик батареи показывает 39 °C или выше.

Это тесты без установки и без управления экраном. Для проверки частоты показа и потребления на экране есть отдельная [проверка с тестовым APK](../README.md#отдельная-проверка-на-pixel) с параметром `--native`. Числа и границы измерений собраны в [PERFORMANCE.md](../PERFORMANCE.md).

## От приёма до отрисовки без JVM

Проба с локальным имитатором использует рабочие `luma-core::ptpip::Session` и `luma-render::Monitor`. Ключ `--no-default-features` отключает адаптер приложения и зависимости JNI. Сборка включает PTP/IP, проверку границ JPEG, системный декодер, загрузку в текстуру, Resolve, пикинг и графики с частотой 5 Гц. Разрешение стенда 1024 × 576, экран не задействован. Для этого опыта не нужно подключение к настоящей камере.

```powershell
cargo test --release --locked --no-default-features --manifest-path native/Cargo.toml
./native/build.ps1 -Gpu -Test
python -B tests/native_stream.py dx12 --iterations 120
python -B tests/native_stream.py vulkan --iterations 120
python -B tests/device_core.py --serial <устройство> --gpu --iterations 600 --power ptp
```

Имитатор слушает временный порт на 127.0.0.1. На Android тест создаёт временное обратное соединение ADB, которое удаляется по завершении. Из заголовка Sony выбираем область JPEG и передаём её декодеру на время заимствования буфера. Внутри тестового JPEG меняется номер кадра, за ним идут служебные данные с ещё одним маркером конца. Тесты Windows также проверяют намеренное повторение одного кадра. Отслеживание номера относится к имитатору.

В `transport_ms` входит получение текущего кадра, в `gpu_done_ms` входит время от запроса до синхронизации очереди на каждом втором кадре. Экран, драйвер физической USB-камеры, частота матрицы Sony, подключение через точку доступа и задержка человека в измерения не входят. `late` означает выход за отведённый интервал перед очередной отправкой. При перезапуске ADB проверка обрывается и весь прогон нужно повторить.

## Прямой доступ GPU к буферу декодера

Отдельный путь на интегрированных GPU, которые поддерживают [MAPPABLE_PRIMARY_BUFFERS](https://docs.rs/wgpu/31.0.1/wgpu/struct.Features.html#associatedconstant.MAPPABLE_PRIMARY_BUFFERS). WIC или AImageDecoder заполняет один из двух RGBA8-буферов. WGSL извлекает каналы из того же хранилища. Повторная запись возможна только по сигналу завершения работы с буфером. Это убирает явную передачу в текстуру, внутренние перемещения в драйвере здесь не измеряются.

```powershell
python -B tests/native_stream.py dx12 --iterations 120 --direct
python -B tests/native_stream.py vulkan --iterations 120 --direct
python -B tests/device_core.py --serial <устройство> --gpu --iterations 600 --power direct
python -B tests/device_core.py --serial <устройство> --gpu --iterations 600 --power ptp-direct
```

Сравниваем с теми же командами без `--direct` на Windows и с `--power wave` или `--power ptp` на Android. Вне замера два разных набора пикселей проходят оба слота. Сверяем картинку, пикинг, зеркалирование, False Color и графики. [Результаты](../PERFORMANCE.md) не дают оснований включать этот путь по умолчанию.

## Вывод и буферы реального времени

Библиотека `luma-render` пока подключена только к проверочному процессу. В ней есть декодер Windows WIC или Android AImageDecoder, два буфера `live::Upload`, цвет и ассистенты `Monitor`, графики `scopes` и [системная поверхность](https://docs.rs/wgpu/31.0.1/wgpu/struct.Surface.html) `output::Output`. Кадр публикуется в SDR без повторной гаммы. Для 1:1 в RGBA8 достаточно одного прохода. При других размерах изображение сначала обрабатывается в координатах камеры, затем линейно масштабируется с сохранением пропорций. Для телефона доступно выравнивание влево, для Windows по центру. Сами системные окна, разрешения USB, элементы управления и жизненный цикл остаются у хоста.

1. При сворачивании вызвать `resize` с нулевой площадью и приостановить чтение. В случае потери поверхности освободить `Output` перед старым окном и привязать новое. Изменение размера невозможно при живом кадре благодаря заимствованию.
2. Перед запросом превью вызвать `Upload::try_begin` и получить поверхность. Если оба буфера заняты, на этом такте нечего загружать. Можно вернуться к работе по следующему сигналу вывода. Допускаются RGBA8-текстуры с выровненным шагом строки, включая ширины 640, 1024 и 1280.
3. `Destination::decode` получает JPEG на время одного вызова. Ошибка декодирования или отмена до отправки сохраняют доступ к памяти. Только полностью декодированный кадр получает метод `submit`. Он помещает передачу в текстуру, проход монитора и активные графики в одну очередь. Завершение [map_buffer_on_submit](https://docs.rs/wgpu/31.0.1/wgpu/struct.CommandEncoder.html#method.map_buffer_on_submit) разрешает повторное использование буфера. Ожидания всей очереди внутри этого пути нет.
4. После отправки выполнить `Frame::present`. Для проверки Windows используется невидимое HWND без активации, на Android — [AImageReader](https://developer.android.com/ndk/reference/group/media) с [ANativeWindow](https://developer.android.com/ndk/reference/group/a-native-window). В сверке читаем все пиксели, в тестах мощности синхронизация идёт через файловый дескриптор готовности без чтения содержимого кадра на CPU.

```powershell
./native/build.ps1 -Gpu -Test
python -B tests/native_frames.py build/gpu-qa
./native/gpu/target/release/luma-render.exe dx12 build/gpu-qa 0 surface
./native/gpu/target/release/luma-render.exe vulkan build/gpu-qa 120 queued-usb-fit
python -B tests/native_stream.py dx12 --iterations 120 --surface fit --sync-each
python -B tests/native_stream.py vulkan --iterations 120 --surface fit --queued
python -B tests/device_core.py --serial <устройство> --gpu --surface
python -B tests/device_core.py --serial <устройство> --gpu --iterations 600 --power usb-fit --queued
python -B tests/device_core.py --serial <устройство> --gpu --iterations 600 --power usb-fit --sync-each
python -B tests/device_core.py --serial <устройство> --packaged --apk "release/LUMA Monitor.apk"
```

`present` запрашивает поверхность 1024 × 576, `fit` задаёт 2880 × 1920 на Windows или 2424 × 1080 на Android. Префикс `usb` означает **пакеты в оперативной памяти** с настоящим синтаксисом запроса GetObject для Live View. Библиотека `luma_core::usb` принимает раздробленные данные и ответ из функции чтения. Успешный ответ открывает доступ к JPEG в том же буфере. Нет доступа к драйверу телефона, командам спуска и снятым фото. Префикс `ptp` в тестах Android добавляет транспорт PTP/IP с имитатором на ПК.

`--sync-each` измеряет время от запроса до синхронизации каждого кадра. Без флага замер на втором кадре пары пропускает отдельные обновления waveform. `--queued` проверяет неблокирующий путь, время постановки в очередь и частоту отправки. В этом режиме нет оценки времени завершения GPU. Тест завершается ошибкой при нехватке буферов. `comparable_30fps` отмечает среднюю частоту в пределах 1% от 30 кадров/с, число пропусков дедлайна `late` анализируем отдельно. У всех режимов есть отдельный прогрев и финальная синхронизация для проверки пикселей.

`--packaged` загружает релизный DEX и JNI из APK через отдельный процесс, проверяя PTP/IP на самом устройстве. Стенд не устанавливает APK поверх основной версии. Все команды требуют явно выбранного устройства. Файлы теста удаляются по завершении.
