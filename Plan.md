# План разработки 3D игрового движка (Rust + ECS + Luau)

## 1. Цели, границы (Non-Goals) и архитектура

Разработать модульный 3D-движок на Rust с визуальным редактором в духе Unity/Hazel и измеримой производительностью, заданной метриками Этапа 11 (CPU-бюджет сцены и рендера менее 4 мс на 50 000 сущностях в --release, нулевые аллокации в горячих циклах, стабильно не ниже 60 FPS на стресс-сцене в 1080p на дискретной GPU среднего класса).

### Цели версии V1

- Ядро и сцена: Rust + лёгкий ECS (hecs), иерархия на прямых `hecs::Entity` с dirty-флагами для статики, разделение GlobalTransform (логика/физика) и RenderGlobalTransform (рендер), двухуровневая рефлексия (ComponentRegistry + InspectorRegistry).
- Ассеты: Выделенный CPU-крейт `engine_assets` с `Handle<T>`, `AssetStorage<T>`, адресацией подассетов (AssetPath), AssetServer, встроенными примитивами и placeholder-ассетами (`builtin://missing_mesh`, `builtin://missing_material`), полностью независимый от GPU и рендера.
- Рендеринг: Общий GpuContext и 3D PBR-рендерер на wgpu с IBL, 4x MSAA (с resolve до tonemapping), HDR + ACES tonemapping, мипмапами, режимами прозрачности (Opaque, Mask, Blend), тенями от DirectionalLight (с отдельным Light Frustum Culling и PCF), камерным Frustum Culling (однопоточным и параллельным на rayon с per-chunk буферами) и GPU Instancing.
- Физика: rapier3d с фиксированным шагом симуляции, полной синхронизацией динамических и кинематических тел, динамическим созданием и удалением Rapier-хэндлов в рантайме, явной телепортацией, интерполяцией трансформаций для динамических и кинематических тел и TriMesh-коллайдерами через `engine_assets`.
- Скриптинг: Luau через mlua (типизированная байткод-ВМ с песочницей). Все горячие циклы (трансформации, каллинг, физика, батчинг) выполняются в Rust; Luau отвечает за высокоуровневую игровую логику.
- Единый цикл симуляции (`engine_game`): Общий headless-крейт `engine_game` с `Simulation::tick`(dt) и `Simulation::tick_paused`(), объединяющий сцену, физику и Luau, чтобы Play Mode в редакторе и финальный `engine_runtime` исполняли идентичный цикл кадра без дублирования кода.
- Редактор: Визуальный интерфейс на egui + `egui_dock` с offscreen-вьюпортом, деревом иерархии, инспектором, браузером ассетов, консолью, Undo/Redo (с сохранением порядка дочерних узлов), 3D-гизмо и режимом Play/Pause/Stop.
- Standalone Runtime: Отдельный лёгкий бинарник `engine_runtime` без зависимостей egui и кода редактора, переиспользующий GpuContext из `engine_render` и Simulation из `engine_game`.

### Явные ограничения (Non-Goals для V1)

Следующие подсистемы намеренно исключены из V1. Их не проектируют и не реализуют на этапах V1:

- Автоматическая выгрузка неиспользуемых ассетов, подсчёт ссылок (refcounting), стриминг и сборка мусора в AssetServer / GpuAssetCache (в V1 `Handle<T>` является лёгким Copy-идентификатором без счётчика ссылок; загруженные ассеты очищаются только явно при создании новой или загрузке другой сцены).
- Кроссплатформенный побитовый детерминизм физики (enhanced-determinism без многопоточности).
- Аудиодвижок и пространственный звук.
- Скелетная анимация (skinning, blend trees, state machines).
- Игровой UI (HUD, меню, канвасы внутри `engine_runtime`).
- Система префабов и вложенных префабов (в V1 сцена плоская по файлам; спавн идёт через создание сущностей и добавление компонентов).
- Тени от PointLight (в V1 тени отбрасывает только основной DirectionalLight).
- Сетевой код и мультиплеер.
- Визуальный редактор шейдеров/материалов и продвинутый постпроцессинг (SSAO, Bloom, SSR, TAA).
- Мобильные платформы, WebAssembly и консоли (цель V1 — десктоп: Windows / Linux / macOS).

### Базовый стек крейтов

| Подсистема | Крейты | Примечания |
| --- | --- | --- |
| Окно и ввод | winit | Использовать актуальный трейт ApplicationHandler |
| Графика | wgpu, bytemuck | GpuContext живёт в `engine_render`; шейдеры на WGSL; буферы через #[repr(C)] + Pod / Zeroable |
| Ассеты (CPU) | gltf, image | Живут в `engine_assets`; без зависимостей от wgpu |
| Математика | glam | Включить features serde и bytemuck |
| ECS | hecs | Обернуть в Scene + ComponentRegistry |
| Редактор UI | egui, egui-wgpu, egui-winit, `egui_dock`, transform-gizmo-egui | Критично: подобрать и зафиксировать взаимно совместимые версии всей связки (включая wgpu, winit и transform-gizmo-egui) на Этапе 0. Выбор крейта графа нод для V2 (Этап 13) не должен тормозить версии egui/wgpu для V1 |
| Физика | rapier3d | Меши для TriMesh брать из `engine_assets` |
| Скриптинг | mlua | Features: ["luau", "vendored", "serialize"] |
| Сериализация | serde, ron, uuid | Читаемый формат сцен .ron со стабильными Uuid сущностей и путями AssetPath |
| Параллелизм и тесты | rayon, criterion, tracing, tracing-subscriber, notify, anyhow | Параллельный каллинг с per-chunk буферами, бенчмарки, логи, hot-reload watcher, ошибки |

## 2. Строгие правила разработки

1. Работа строго по одному микро-этапу: Выполнять только запрошенный этап (например, строго 2a, затем 2b). Не перескакивать вперёд и не реализовывать функциональность будущих этапов «про запас».
2. Единые версии в workspace: На Этапе 0 подобрать и зафиксировать в корневом Cargo.toml ([workspace.dependencies]) взаимно совместимые версии winit, wgpu, egui, egui-wgpu, egui-winit, `egui_dock` и transform-gizmo-egui.
3. Строгий ациклический граф зависимостей:
    - Ни один крейт, кроме `engine_editor`, не имеет права зависеть от egui и transform-gizmo-egui.
    - Ни один крейт, кроме `engine_render` и бинарников (`engine_editor`, `engine_runtime`), не имеет права зависеть от wgpu и winit.
    - `engine_physics` и `engine_game` зависят от `engine_assets` и `engine_scene`, но никогда от `engine_render`.
4. Никаких паник на пользовательских данных: В загрузчиках ассетов, сериализации сцен, редакторе и скриптинге запрещены .unwrap() и .expect() на внешних данных. Все ошибки возвращаются через `anyhow::Result` и выводятся в консоль редактора.
5. Нулевые аллокации в горячем цикле: Обход ECS, пересчёт иерархии, Frustum Culling (включая rayon-путь через заранее выделенные per-chunk буферы вместо `par_iter`().collect()), упаковка буферов инстансинга и шаг физики должны переиспользовать заранее выделенные буферы (`Vec::clear`()), а не аллоцировать коллекции на каждом кадре.
6. Никаких скрытых заглушек: Если что-то отложено, ставить явный комментарий TODO(Phase X) и не маскировать под рабочую реализацию.
7. Обязательная проверка каждого этапа: Этап считается завершённым только после прохождения:
    - `cargo check --workspace --all-targets`
    - `cargo test --workspace`
    - `cargo clippy --workspace --all-targets` (без критических предупреждений)
    - Плюс ручная проверка визуальных критериев там, где задействован GPU.

## 3. Структура Cargo Workspace и граф зависимостей

```text
engine/
├── Cargo.toml                  # Workspace manifest + [workspace.dependencies]
├── BENCHMARKS.md               # Зафиксированные замеры производительности (Этап 11)
├── assets/                     # Сцены (.ron), модели (.glb/.gltf), HDR-карты, скрипты (.luau), шейдеры (.wgsl)
│   ├── hdr/
│   ├── models/
│   ├── scenes/
│   ├── scripts/
│   └── shaders/
└── crates/
   ├── engine_core/            # Time, InputState, Uuid, Aabb, Frustum, события, базовые типы
   ├── engine_assets/          # Handle<T>, AssetPath, AssetStorage<T>, AssetServer, CPU-меши/текстуры/материалы, glTF/HDR
   ├── engine_scene/           # Scene поверх hecs, компоненты, иерархия на Entity + dirty-флаги, ComponentRegistry, .ron
   ├── engine_render/          # GpuContext (wgpu), GPU-кэш ассетов, PBR+IBL+4x MSAA+ACES, тени, culling, instancing
   ├── engine_physics/         # rapier3d, синхронизация ECS, кинематика, телепортация, интерполяция, коллизии, raycast
   ├── engine_scripting/       # Luau VM (mlua), Luau API, CommandBuffer, hot-reload (notify), fault-изоляция
   ├── engine_game/            # Simulation::tick / tick_paused (единый цикл кадра для Play Mode и Runtime + сквозные тесты)
   ├── engine_editor/          # Бинарник редактора (egui + egui_dock + InspectorRegistry + UndoStack + гизмо)
   └── engine_runtime/         # Бинарник standalone-игры без egui и редакторских зависимостей
```

### Матрица допустимых зависимостей между крейтами

- `engine_core` → нет внутренних зависимостей.
- `engine_assets` → `engine_core`.
- `engine_scene` → `engine_core`, `engine_assets`.
- `engine_render` → `engine_core`, `engine_assets`, `engine_scene`.
- `engine_physics` → `engine_core`, `engine_assets`, `engine_scene`.
- `engine_scripting` → `engine_core`, `engine_assets`, `engine_scene`, `engine_physics`.
- `engine_game` → `engine_core`, `engine_assets`, `engine_scene`, `engine_physics`, `engine_scripting`.
- `engine_runtime` → `engine_core`, `engine_assets`, `engine_scene`, `engine_physics`, `engine_scripting`, `engine_game`, `engine_render` (все, кроме `engine_editor`).
- `engine_editor` → все крейты, кроме `engine_runtime`.

## 4. Ключевые архитектурные контракты

### 4.1. Система координат и единицы измерения

- Правосторонняя система Y-up: +Y вверх, +X вправо, -Z вперёд (совместима с glTF и glam).
- 1 единица мира равна 1 метру; углы в API и сериализации хранятся в радианах (кватернионах), в UI Инспектора отображаются и редактируются в градусах.

### 4.2. Ассеты, подассеты, placeholder-ы и политика очистки AssetServer

- Рантайм vs сериализация: Внутри ECS-компонентов хранятся дешёвые Copy-хэндлы `Handle<T>` (индекс + поколение, без refcounting). В файлы .ron хэндлы никогда не записываются — вместо них пишется строковый AssetPath.
- Адресация подассетов (AssetPath): Формат "relative/path.ext" или "relative/path.ext#`subasset_label`", а также встроенные ресурсы:
    - Примитивы: "builtin://cube", "builtin://plane", "builtin://sphere", "`builtin://default_material`".
    - Заглушки отсутствующих файлов: "`builtin://missing_mesh`" (куб с маркерными UV) и "`builtin://missing_material`" (ярко-пурпурный emissive материал, хорошо заметный во вьюпорте).
- Обработка отсутствующих файлов при загрузке .ron: Если указанный в сцене AssetPath не найден на диске или повреждён, загрузка сцены не прерывается — в Console пишется ERROR, в компонент подставляется Handle на `builtin://missing_mesh` или `builtin://missing_material`, а исходный путь сохраняется в метаданных компонента, чтобы его можно было увидеть в Инспекторе и не потерять при пересохранении.
- Политика `clear_non_builtin`(): Метод `AssetServer::clear_non_builtin`() вызывается исключительно при действиях New Scene и Load Scene (и никогда при нажатии Stop в Play Mode) — всегда в связке с `GpuAssetCache::clear_non_builtin`() и `UndoStack::clear`().

### 4.3. Иерархия на `hecs::Entity`, двухпроходная сборка и dirty-флаги

- Для исключения поисков по HashMap в горячем цикле компоненты иерархии хранят нативные идентификаторы ECS: Parent(`hecs::Entity`) и Children(`Vec<hecs::Entity>`).
- Parent и Children вынесены из ComponentRegistry: Иерархией управляет напрямую Scene, так как `hecs::Entity` нельзя сериализовать или клонировать изолированно на уровне одного компонента.
- Единый источник порядка в .ron: Файл сцены хранит плоский список entities: `Vec<SerializedEntity>`, где каждая запись содержит uuid: Uuid, parent: `Option<Uuid>` и components. Порядок элементов в этом списке однозначно определяет порядок «соседей» (детей у одного родителя) — дублирующее поле children в .ron не пишется.
- Двухпроходная загрузка (.ron) и клонирование (`clone_scene`):
    - Проход 1: Валидация уникальности Uuid (при дубликате возвращается Err), создание сущностей, построение таблицы соответствия (Uuid → `hecs::Entity` при загрузке или OldEntity → NewEntity при клонировании) и восстановление/клонирование обычных компонентов через ComponentRegistry.
    - Проход 2: Валидация ссылок parent (при несуществующем Uuid или цикле в графе родителей возвращается Err без паники) и связывание Parent / Children строго в порядке следования записей, после чего корневым узлам выставляется TransformDirty.
- Двустороннее отображение Uuid ↔ `hecs::Entity` внутри Scene используется только на границах: сериализация/десериализация .ron, команды UndoStack, выделение в UI и Luau API.
- Разделение трансформов и TransformDirty:
    - GlobalTransform(Mat4) — авторитетная мировая поза для логики, скриптов и рейкастов.
    - RenderGlobalTransform(Mat4) — мировая поза для рендера, камерного и теневого culling и GPU Instancing.
    - При изменении Transform или иерархии сущность помечается TransformDirty. Система `propagate_transforms` пропускает чистые поддеревья, пересчитывает GlobalTransform для изменённых веток, сразу же копирует GlobalTransform в RenderGlobalTransform для этих веток и только после этого снимает TransformDirty.

### 4.4. Двухуровневая рефлексия (ComponentRegistry + InspectorRegistry)

- Уровень 1 (`engine_scene`::ComponentRegistry): Не зависит от egui. Хранит только обычные (не иерархические) компоненты. Контексты сериализации позволяют прозрачно преобразовывать `Handle<T>` ↔ AssetPath:
    - `SerializeContext<'a>` { assets: &'a AssetServer }
    - `DeserializeContext<'a>` { assets: &'a mut AssetServer }
    - Каждый зарегистрированный компонент предоставляет:
        - `type_name`: &'static str
        - `serialize_entity`(&World, Entity, &SerializeContext) -> `Option<ron::Value>`
        - `deserialize_into`(&mut World, Entity, &`ron::Value`, &mut DeserializeContext) -> `Result<()>`
        - `clone_entity_component`(&World, Entity, &mut World, Entity) (для Play-снапшота и Undo)
        - `insert_default`(&mut World, Entity) и remove(&mut World, Entity)
        - `has_component`(&World, Entity) -> bool
- Уровень 2 (`engine_editor`::InspectorRegistry): Сопоставляет `type_name` / TypeId с функцией отрисовки UI в egui (fn(&mut `egui::Ui`, &mut Scene, &mut AssetServer, Uuid) -> EditResult). Возвращаемый EditResult сообщает UndoStack о начале, процессе и завершении редактирования, а также выставляет TransformDirty и (в Play/Paused Mode) PhysicsTeleport при изменении Transform.

### 4.5. Прагматичный Undo/Redo (UndoStack)

- Реализуется в `engine_editor` поверх стека команд (`Vec<Box<dyn EditorCommand>>` + курсор, лимит 100 шагов).
- Команды:
    - CreateEntity
    - DeleteEntity — сохраняет сериализованный снапшот удалённого поддерева с Uuid, а также (`parent_uuid`: `Option<Uuid>`, `sibling_index`: usize) для восстановления ветки строго на прежнюю позицию среди «соседей».
    - ReparentEntity — сохраняет старые и новые (`parent_uuid`, `sibling_index`).
    - AddComponent, RemoveComponent, ModifyComponent (снимок компонента before и after).
- Схлопывание слайдеров и гизмо: Состояние before захватывается при `drag_started`, во время перетаскивания редактируется сцена напрямую, а команда ModifyComponent пушится в стек ровно один раз при `drag_stopped` или потере фокуса текстового поля.

### 4.6. Контракт 3D-физики (rapier3d)

- Правило иерархии: В V1 RigidBodyComponent поддерживается только на корневых сущностях (без Parent). Если RigidBodyComponent добавлен на дочернюю сущность, при запуске Play Mode / Runtime физика игнорирует это тело и выводит однократный WARN в Console. Дочерние сущности несут визуальные меши и автоматически наследуют GlobalTransform и RenderGlobalTransform от физического корня. ColliderComponent на сущности с RigidBodyComponent привязывается к нему; ColliderComponent на корневой сущности без RigidBodyComponent работает как статический коллайдер.
- Правило масштаба (Transform.scale): При создании коллайдера абсолютный масштаб (scale.abs()) запекается в геометрию формы:
    - Cuboid и TriMesh: масштабируются покомпонентно (sx, sy, sz).
    - Ball и Capsule: масштабируются по max(sx, sy, sz); если масштаб неравномерный, в Console пишется однократный WARN.
- Динамический жизненный цикл хэндлов: PhysicsWorld хранит таблицы Entity ↔ RigidBodyHandle и Entity ↔ ColliderHandle. На каждой фазе Physics Sync IN мир сверяется с Scene:
    - Новые сущности или сущности с добавленными в рантайме RigidBodyComponent / ColliderComponent получают соответствующие хэндлы в Rapier.
    - Осиротевшие хэндлы (после Despawn сущности или RemoveComponent) гарантированно удаляются из RigidBodySet / ColliderSet и внутренних карт, чтобы не оставлять «призрачных» коллайдеров.
- Кинематические тела (KinematicPositionBased): Кинематические платформы и движущиеся препятствия должны управляться скриптом внутри `on_fixed_update`. На фазе Physics Sync IN текущий Transform каждой кинематической сущности передаётся в Rapier через rb.`set_next_kinematic_position`(...).
- Телепортация (PhysicsTeleport): Любое явное изменение Transform динамического или кинематического тела извне (Entity.`set_position` / `set_rotation_euler` из Luau, либо перетаскивание гизмо/слайдером в Play/Paused Mode) помечает сущность флагом PhysicsTeleport. На фазе Physics Sync IN физика вызывает rb.`set_position`(..., true), приравнивает PreviousTransform = Transform (чтобы интерполяция не «протаскивала» объект через всю сцену) и снимает флаг.
- Fixed Timestep и интерполяция (Dynamic + KinematicPositionBased):
    - Шаг симуляции фиксирован (`FIXED_DT` = 1.0 / 60.0) с ограничением `frame_dt.min`(0.1).
    - Критично: PreviousTransform для всех Dynamic и KinematicPositionBased тел фиксируется в самом начале каждого фиксированного шага до вызова `on_fixed_update`, чтобы изменение позиции кинематической платформы внутри `on_fixed_update` корректно участвовало в интерполяции.
    - После завершения цикла фиксированных шагов вычисляется alpha = accumulator / `FIXED_DT`, и система `update_render_transforms`(alpha) перезаписывает RenderGlobalTransform для всех Dynamic и KinematicPositionBased корней (и их дочерних визуальных узлов) интерполированной позой (`Vec3::lerp` + `Quat::slerp`).

### 4.7. Контракт скриптинга на Luau

- Граница производительности: Вызовы из Luau в Rust пересекают границу VM. Luau используется для логики, ввода, состояний и событий; массовая обработка сущностей, рендер и физика остаются в Rust.
- Безопасность мёртвых EntityHandle: Скрипт может сохранять ссылку на сущность, которая позже была удалена (пуля, цель, `other_id` из коллизии).
    - В Luau API предоставляется метод entity:`is_valid`() -> bool.
    - Вызов методов чтения (`get_position`, `get_world_position`, `get_render_position`, `get_rotation_euler`) на удалённой сущности возвращает nil без ошибки.
    - Вызов мутаторов (`set_position`, translate, `apply_impulse`, destroy и т. д.) на удалённой сущности является безопасным no-op и пишет однократный WARN на экземпляр скрипта, не переводя скрипт в состояние faulted.
- Локальные и мировые координаты:
    - entity:`get_position`() / entity:`set_position`(x, y, z) работают с локальным Transform сущности.
    - entity:`get_world_position`() возвращает актуальную мировую позицию: если у сущности и её предков нет TransformDirty, берётся трансляция из GlobalTransform, а если родитель уже был сдвинут в текущем тике до шага 4 — мировая матрица вычисляется на лету подъёмом по цепочке Parent.
    - entity:`get_render_position`() → x, y, z возвращает мировую позицию для отрисовки. В `on_late_update` это интерполированная поза текущего кадра, с учётом уже выполненных правок текущей поздней фазы. В более ранних хуках она отражает последнюю вычисленную позу рендера, а не текущее состояние физики. Для игровой логики используй `get_world_position`; для камеры, следующей за видимой сущностью, — `on_late_update` и `get_render_position`.
- CommandBuffer, резервирование Uuid и видимость в том же тике:
    - Структурные изменения мира (SpawnEmpty, Despawn, SetParent, AddComponent, RemoveComponent) буферизуются в CommandBuffer и применяются атомарно в точках flush (раздел 4.8).
    - Scene.`spawn_empty`(name) немедленно резервирует новый Uuid, помещает SpawnEmpty { uuid, name } в CommandBuffer и возвращает EntityHandle(uuid).
    - Любые последующие мутирующие вызовы на этом EntityHandle в том же тике (`set_position`, `set_rotation_euler`, `set_linear_velocity`, `apply_impulse`, destroy и т. д.), пока Uuid ещё отсутствует в Scene, также ставятся в очередь CommandBuffer и исполняются строго по порядку сразу после создания сущности.
    - Ограничение чтения в том же тике: Scene.`find_by_name` и методы чтения (`is_valid`, `get_position`, `get_world_position`, `get_render_position`) не видят зарезервированную, но ещё не применённую сущность в том же тике — она становится доступной сразу после ближайшего flush.
- Изоляция ошибок (faulted): Ошибка в любом хуке перехватывается, логируется со стектрейсом ровно один раз, а экземпляр скрипта помечается faulted = true и не вызывается до исправления и сохранения файла или перезапуска Play Mode.
- Политика состояния при Hot-Reload: Состояние экземпляра хранится в таблице self.state. При перезагрузке .luau движок перекомпилирует модуль, переносит старую self.state, сбрасывает faulted = false и вызывает опциональный `on_reload`(self). При синтаксической ошибке движок не падает, логирует ошибку и ставит faulted = true. Локальные переменные уровня модуля и замыкания при перезагрузке сбрасываются.

### 4.8. Строгий порядок систем в кадре (`engine_game`::Simulation)

#### 1. Режим Play Mode / `engine_runtime` (`Simulation::tick`(`raw_dt`)):

1. Окно и ввод: Обновление Time (с ограничением `frame_dt` = `raw_dt.min`(0.1)) и InputState, обработка событий notify для Hot-Reload скриптов.
2. Переменный тик логики: Вызов `on_update`(dt) для всех активных не-faulted Luau-скриптов → немедленный `CommandBuffer::flush` (применение спавна, удаления и мутаций, выставление TransformDirty и PhysicsTeleport).
3. Цикл фиксированных шагов (выполняется, пока accumulator равен или больше `FIXED_DT`):
    - Snapshot для интерполяции: Запись текущего Transform в PreviousTransform для всех Dynamic и KinematicPositionBased сущностей (выполняется до `on_fixed_update`, чтобы кинематическое движение корректно интерполировалось).
    - Вызов `on_fixed_update`(`FIXED_DT`) → `CommandBuffer::flush`.
    - Physics Sync IN: сверка и создание/удаление Rapier-хэндлов; применение PhysicsTeleport (вызов rb.`set_position` + сброс PreviousTransform = Transform); передача Transform в KinematicPositionBased (rb.`set_next_kinematic_position`).
    - `PhysicsWorld::step`() и уменьшение accumulator на `FIXED_DT`.
    - Physics Sync OUT: запись новых поз динамических тел из Rapier в Transform и выставление TransformDirty.
    - Сбор и рассылка событий `on_collision_enter` / `on_collision_exit` в Luau → `CommandBuffer::flush`.
4. Иерархия трансформов и интерполяция:
    - `propagate_transforms`: пересчитывает GlobalTransform для всех веток с TransformDirty (пропуская чистые поддеревья), сразу же копирует обновлённый GlobalTransform в RenderGlobalTransform и снимает TransformDirty.
    - `update_render_transforms`(alpha): для всех активных Dynamic и KinematicPositionBased корней (и их дочерних визуальных узлов) перезаписывает RenderGlobalTransform интерполированной позой между PreviousTransform и Transform по alpha = accumulator / `FIXED_DT`.
5. Поздний тик: Вызов `on_late_update`(self, dt) после интерполяции, один раз за кадр с тем же ограниченным dt, что и `on_update`. После `CommandBuffer::flush` пересчитываются только изменённые ветки: GlobalTransform наследуется от авторитетной позы родителя, RenderGlobalTransform — от его видимой позы. Остальные позы рендера не меняются. Физические команды ждут следующего фиксированного шага.
6. Рендер: Камерный Frustum Culling, теневой Light Frustum Culling, сборка батчей GPU Instancing и отрисовка всегда читают исключительно RenderGlobalTransform.

#### 2. Режим Paused (`Simulation::tick_paused`() — Play Mode на паузе):

1. Активные фазы Luau (включая позднюю) и шаги физики полностью пропускаются; accumulator и alpha замораживаются.
2. Если пользователь в редакторе вручную изменил сущность через Инспектор или Гизмо (появился TransformDirty): выполняется `propagate_transforms` (обновляет GlobalTransform и RenderGlobalTransform изменённой ветки и снимает TransformDirty), а для изменённых физических тел приравнивается PreviousTransform = Transform и выставляется PhysicsTeleport (чтобы при снятии паузы тело не дёрнулось). Все остальные тела сохраняют замороженный интерполированный RenderGlobalTransform.
3. Рендер сцены во вьюпорт по RenderGlobalTransform + работа EditorCamera и UI редактора.

#### 3. Режим Edit Mode (редактор остановлен):

1. Ввод редактора, EditorCamera, UI (Inspector, Hierarchy, Gizmo, UndoStack).
2. `propagate_transforms` (пересчитывает GlobalTransform для веток с TransformDirty, копирует в RenderGlobalTransform и снимает TransformDirty).
3. Рендер сцены во вьюпорт по RenderGlobalTransform (+ опциональный wireframe-проход коллайдеров и отрисовка egui).

## 5. Поэтапный план реализации (микро-этапы)

### Этап 0: Каркас Workspace, общий GpuContext и окно wgpu

**Цель:** Разрешить совместимость всех зависимостей V1, вынести инициализацию wgpu в `engine_render` и запустить окно с clear pass.

- Создать корневой Cargo.toml и все 9 крейтов (`engine_core`, `engine_assets`, `engine_scene`, `engine_render`, `engine_physics`, `engine_scripting`, `engine_game`, `engine_editor`, `engine_runtime`) с соблюдением матрицы зависимостей из раздела 3.
- Подобрать и зафиксировать в [workspace.dependencies] взаимно совместимые версии winit, wgpu, egui, egui-wgpu, egui-winit, `egui_dock` и transform-gizmo-egui.
- В `engine_core` определить базовые типы (Time, InputState, Aabb, Frustum).
- Настроить tracing + tracing-subscriber с выводом в stdout и потокобезопасным кольцевым буфером для будущей консоли редактора.
- В `engine_render` реализовать переиспользуемый GpuContext (Instance, Adapter, Device, Queue, создание и конфигурация Surface, безопасный ресайз с защитой от размера 0x0, восстановление при `SurfaceError::Lost` / Outdated).
- В `engine_editor` реализовать запуск окна через winit (ApplicationHandler), инициализацию GpuContext и игровой цикл с clear pass.

**Автотесты (`cargo test`):**

- Тесты InputState (нажатие, удержание, `just_pressed`, сброс между кадрами).
- Тесты Time (расчёт dt и ограничение максимального dt).

**Критерии приёмки:** `cargo run -p engine_editor` открывает окно без ошибок валидации wgpu, окно корректно ресайзится (включая сворачивание до 0x0 без паники) и чисто закрывается.

### Этап 1: Оболочка редактора (`egui_dock`), Offscreen Viewport и EditorCamera

**Цель:** Перенести 3D-рендер в offscreen-текстуру внутри докинг-интерфейса редактора и добавить свободную камеру.

- Интегрировать egui, egui-winit, egui-wgpu и `egui_dock` в `engine_editor`.
- Собрать докинг-макет: Viewport (центр), Hierarchy (слева), Inspector (справа), Console и Asset Browser (вкладки снизу), верхний Toolbar.
- В `engine_render` создать ViewportTarget (цветовая текстура + Depth32Float) с безопасным пересозданием при изменении размера панели.
- Зарегистрировать текстуру вьюпорта в `egui_wgpu`::Renderer и вывести в панели Viewport.
- Реализовать тестовый 3D-пайплайн (вращающийся цветной куб + сетка пола) и EditorCamera (зажатая ПКМ + WASD/QE + зум колёсиком, активно только при курсоре/фокусе над Viewport).

**Автотесты (`cargo test`):**

- Юнит-тесты матрицы вида и проекции EditorCamera (правосторонняя система координат, проверка векторов forward/right/up).

**Критерии приёмки:** В панели Viewport рендерится 3D-куб на сетке, камера плавно летает, ресайз панелей динамически обновляет aspect ratio без искажений и паник.

### Этап 2a: Каркас `engine_assets`, `Handle<T>`, AssetPath, placeholder-ы и AssetServer

**Цель:** Построить полностью независимый от GPU и сцены CPU-слой хранения ассетов, встроенных примитивов и placeholder-ресурсов.

- В `engine_assets` реализовать:
    - `Handle<T>` (индекс + поколение, Copy, без refcounting), `AssetStorage<T>`.
    - AssetPath с парсингом относительных путей, подассетов (path#label) и схемы builtin://.
    - CPU-структуры: MeshData (позиции, нормали, UV, тангенты, индексы, локальный Aabb), TextureData, MaterialData (AlphaMode, PBR-факторы), EnvironmentMapData.
    - AssetServer с двусторонним кэшем AssetPath ↔ `Handle<T>`, предзагруженными примитивами (builtin://cube, builtin://plane, builtin://sphere, `builtin://default_material`), placeholder-ассетами для отсутствующих файлов (`builtin://missing_mesh`, `builtin://missing_material`) и методом `clear_non_builtin`().

**Автотесты (`cargo test`):**

- Тесты AssetStorage и `Handle<T>` (выдача, получение, удаление, защита от stale handle при переиспользовании слота).
- Тесты AssetPath (парсинг обычного пути, models/helmet.glb#mesh0, builtin://cube).
- Тесты генерации геометрии и вычисления локального Aabb для builtin://cube, builtin://plane, builtin://sphere, `builtin://missing_mesh`.
- Тест `AssetServer::clear_non_builtin`() (встроенные примитивы и placeholder-ы сохраняются, пользовательские удаляются).

**Критерии приёмки:** Весь пакет тестов `engine_assets` зелёный; крейт зависит только от `engine_core` и не тянет wgpu или egui.

### Этап 2b: Лёгкий ECS (hecs), иерархия, TransformDirty и ComponentRegistry

**Цель:** Построить модель сцены с прямой иерархией на Entity, двухпроходным клонированием и слоем рефлексии.

- В `engine_scene` создать Scene поверх `hecs::World` с двусторонним маппингом Uuid ↔ `hecs::Entity`.
- Определить базовые компоненты: Tag, Transform (position, rotation, scale), GlobalTransform (Mat4), RenderGlobalTransform (Mat4), TransformDirty, Parent(`hecs::Entity`), Children(`Vec<hecs::Entity>`), CameraComponent, MeshComponent { mesh: `Handle<MeshData>`, material: `Handle<MaterialData>`, `source_mesh_path`: `Option<AssetPath>`, `source_material_path`: `Option<AssetPath>` }, LightComponent (Directional / Point).
- Реализовать операции иерархии (`set_parent`, `set_parent_at_index`, `remove_parent`, `despawn_recursive`) с защитой от циклов и выставлением TransformDirty.
- Реализовать `propagate_transforms` строго по контракту раздела 4.3: пропуск чистых поддеревьев, пересчёт GlobalTransform, немедленное копирование GlobalTransform в RenderGlobalTransform для изменённых веток и последующий сброс TransformDirty (с переиспользованием рабочего буфера стека без обращений к HashMap).
- Реализовать ComponentRegistry с SerializeContext и DeserializeContext (конвертация `Handle<T>` ↔ AssetPath, с подстановкой `builtin://missing_mesh` / `builtin://missing_material` и логированием ERROR при отсутствии файла) для всех обычных компонентов (исключая Parent и Children).
- Реализовать двухпроходный `Scene::clone_scene`(&self, registry: &ComponentRegistry) (Проход 1 — сущности и компоненты, Проход 2 — связи Parent/Children в исходном порядке).

**Автотесты (`cargo test`):**

- Тест создания, поиска по Uuid, рекурсивного удаления поддерева и вставки по `sibling_index`.
- Тест защиты от циклов при `set_parent`.
- Тест математики `propagate_transforms` на цепочке из 3 вложенных сущностей, проверка одновременного обновления RenderGlobalTransform и сброса TransformDirty, а также тест пропуска чистых поддеревьев.
- Тест двухпроходного `clone_scene`: клонирование дерева сущностей со всеми компонентами и проверка точного сохранения Uuid, порядка детей и значений компонентов.

**Критерии приёмки:** Весь пакет тестов `engine_scene` зелёный; крейт не зависит от egui и wgpu.

### Этап 3: Панели Hierarchy, Inspector, Asset Browser, Console и система Undo/Redo

**Цель:** Сделать сцену полностью редактируемой из UI с безопасным откатом действий.

- Реализовать в `engine_editor` реестр InspectorRegistry для отрисовки всех компонентов из ComponentRegistry через `egui::DragValue` (углы вращения в градусах с защитой от скачков Эйлера; поля ассетов показывают AssetPath с выбором встроенных примитивов или пути).
- Реализовать панель Hierarchy: древовидное отображение, выделение кликом, создание/удаление сущностей, смена родителя (контекстное меню или drag-and-drop).
- Реализовать панель Inspector: редактирование компонентов выбранной сущности, меню «Add Component» / «Remove Component» на базе ComponentRegistry.
- Реализовать панель Asset Browser (на этом этапе — read-only навигатор по папке assets/): просмотр каталогов и файлов (.ron, .luau, .glb, .gltf, .hdr), кнопка обновления, выбор относительного пути для текстовых полей компонентов (импорт .glb/.gltf в сцену добавляется на Этапе 6).
- Реализовать панель Console, читающую записи из кольцевого буфера tracing с фильтрацией по уровням (INFO, WARN, ERROR) и кнопкой очистки.
- Реализовать UndoStack (Ctrl+Z / Ctrl+Y) с командами CreateEntity, DeleteEntity (с сохранением (`parent_uuid`, `sibling_index`)), ReparentEntity, AddComponent, RemoveComponent, ModifyComponent и схлопыванием перетаскивания слайдеров.

**Автотесты (`cargo test`):**

- Тесты UndoStack: создание 3 дочерних сущностей → редактирование компонента → удаление средней дочерней сущности → undo → проверка, что она восстановилась ровно на индекс 1 среди «соседей» (а не в конец) вместе со всеми компонентами → проверка redo.

**Критерии приёмки:** В редакторе можно собрать иерархию из нескольких примитивов, подвигать их ползунками, удалить родителя или среднего ребёнка, нажать Ctrl+Z — вся ветка полностью восстанавливается на своё место.

### Этап 4: Двухпроходная сериализация сцен (.ron) и режим Play / Pause / Stop

**Цель:** Добавить сохранение/загрузку проектов с переносимыми путями ассетов, устойчивой обработкой ошибок файлов и безопасным переключением режимов.

- Реализовать двухпроходное сохранение и загрузку Scene в .ron через ComponentRegistry + SerializeContext / DeserializeContext:
    - При сохранении пишется единый плоский список entities: `Vec<SerializedEntity>` с полями uuid, parent: `Option<Uuid>` и components (без дублирующего списка children — порядок в entities задаёт порядок детей).
    - При загрузке: Проход 1 проверяет уникальность Uuid, создаёт сущности и загружает компоненты (подставляя `builtin://missing_mesh` / `builtin://missing_material` и логируя ERROR при отсутствующих файлах ассетов); Проход 2 проверяет существование parent и отсутствие циклов, после чего строит связи Parent/Children.
- Обеспечить вызов `AssetServer::clear_non_builtin`() + `GpuAssetCache::clear_non_builtin`() + `UndoStack::clear`() строго при действиях New Scene и Load Scene (и никогда при Stop).
- Добавить в Toolbar кнопки New, Save, Load, Play, Pause, Stop и индикатор режима (Edit / Play / Paused).
- Реализовать изолированный Play Mode и Paused Mode (по контракту раздела 4.8):
    - При нажатии Play `editor_scene` клонируется в `runtime_scene` через `clone_scene`.
    - При нажатии Pause замораживается симуляция, сохраняя интерполированные позы во вьюпорте.
    - При нажатии Stop `runtime_scene` уничтожается, редактор возвращается к исходной `editor_scene` без очистки AssetServer.

**Автотесты (`cargo test`):**

- Round-trip тест сериализации: создать сцену с иерархией, встроенными мешами и всеми компонентами → сериализовать в .ron → проверить, что в .ron записаны AssetPath и отсутствует дублирующее поле children → десериализовать (включая случай, где дочерняя сущность в файле идёт раньше родительской) в пустую Scene с чистым AssetServer → проверить равенство Uuid, порядка иерархии и валидность восстановленных `Handle<T>`.
- Негативные тесты загрузки .ron (все без паник):
    - Цикл в parent (A -> B -> A) → возврат Err.
    - Дубликат Uuid → возврат Err.
    - Ссылка parent: Some(`unknown_uuid`) → возврат Err.
    - Несуществующий путь модели/материала в MeshComponent → успешная загрузка сцены с подстановкой `builtin://missing_mesh` / `builtin://missing_material` и записью ERROR в лог.
- Тест Play/Stop изоляции: клонировать сцену, изменить трансформации и удалить сущность в клоне, проверить, что оригинал не изменился.

**Критерии приёмки:** Сцена сохраняется в .ron, открывается после перезапуска редактора; битые ссылки на ассеты отображают пурпурную заглушку вместо падения; любые изменения в Play Mode бесследно откатываются по нажатию Stop.

### Этап 5a: GpuAssetCache, базовый PBR-рендерер, 4x MSAA и HDR ACES Tonemapping

**Цель:** Построить качественный forward PBR-пайплайн с MSAA и корректным HDR-выводом.

- В `engine_render` реализовать GpuAssetCache (с методом `clear_non_builtin`() для смены сцен): ленивая загрузка MeshData/TextureData/MaterialData из AssetServer в GPU-буферы и текстуры по `Handle<T>` без дублирования.
- Перевести ViewportTarget на 4x MSAA (с переключателем 1x / 4x в настройках вьюпорта) → MSAA resolve в HDR-текстуру (Rgba16Float) → финальный полноэкранный pass ACES Filmic Tonemapping + гамма-коррекция в Rgba8UnormSrgb.
- Написать PBR-шейдер (Cook-Torrance Metallic-Roughness) на WGSL с поддержкой DirectionalLight, массива PointLight (через storage buffer) и временного простого hemisphere ambient (до Этапа 5b).

**Автотесты (`cargo test`):**

- Проверка размеров и выравнивания всех #[repr(C)] uniform/storage структур рендера под требования WGSL (std140/std430).

**Критерии приёмки:** Встроенные примитивы (builtin://sphere, builtin://cube) рендерятся с прямым PBR-освещением от DirectionalLight и PointLight, края геометрии сглажены 4x MSAA, яркие блики мягко сжимаются через ACES без жёсткого клиппинга.

### Этап 5b: Загрузчик .hdr / процедурное небо, предрасчёт IBL и скайбокс

**Цель:** Добавить физически корректное освещение окружения, чтобы металлические и гладкие поверхности выглядели естественно.

- В `engine_assets` реализовать загрузку .hdr (equirectangular) в EnvironmentMapData + процедурный градиент неба как дефолтный фоллбек.
- В `engine_render` реализовать предрасчёт IBL (Image-Based Lighting) на GPU:
    - Конвертация equirectangular .hdr (или процедурного неба) в cubemap.
    - Генерация irradiance map (диффузное освещение окружения).
    - Генерация prefiltered environment map с мип-уровнями по roughness (зеркальные отражения).
    - Генерация BRDF LUT (2D-текстура интегрирования Френеля/шероховатости).
- Подключить IBL-текстуры в основной PBR-шейдер (заменив временный hemisphere ambient) и добавить проход отрисовки скайбокса на фоне.

**Автотесты (`cargo test`):**

- Тест загрузки/фоллбека EnvironmentMapData в `engine_assets` (валидация размеров, отсутствие NaN/бесконечностей в процедурном фоллбеке).

**Критерии приёмки:** На тестовой матрице сфер (metallic от 0 до 1, roughness от 0 до 1) металлические сферы чётко отражают окружение/небо, диэлектрики получают мягкое диффузное освещение от среды, фон отображает корректный скайбокс.

### Этап 6: Загрузчик glTF / GLB, генерация мипмапов и режимы прозрачности

**Цель:** Корректно импортировать и отображать реальные 3D-ассеты вроде DamagedHelmet и Sponza.

- В `engine_assets` реализовать загрузчик glTF / GLB внутри AssetServer:
    - Регистрация подассетов (#meshN, #matN, #texN) в AssetServer по стабильным путям.
    - Автогенерация тангентов при их отсутствии (для корректных normal maps).
    - Извлечение PBR-текстур, параметров материалов (Opaque, Mask { cutoff }, Blend) и структуры узлов GltfSceneBlueprint.
- В `engine_scene` добавить инстанцирование GltfSceneBlueprint в сущности с сохранением дерева Parent/Children и локальных трансформаций.
- В `engine_editor` подключить в Asset Browser действие «Import into Scene» (кнопка/drag-and-drop) для .glb/.gltf файлов с поддержкой Undo/Redo.
- При подготовке ассетов предусмотреть конвертацию экспорта [FerriteCAD](https://github.com/gesriot/ferrite-cad) из `FBX 7.4 ASCII` в `GLB`. Движок загружает результат штатным загрузчиком `GLB`; прямой импорт `FBX` в движке не нужен.
    - По контрактам форматов экспорт FerriteCAD и загрузчик `GLB` используют метры и правостороннюю систему координат с `+Y` вверх. При конвертации сохранить масштаб, ориентацию и трансформации экземпляров: не вносить лишнее масштабирование или поворот. Сквозной импорт ещё не проверен.
- В `engine_render` реализовать автоматическую генерацию мипмапов при загрузке текстур в GPU + анизотропную фильтрацию сэмплера.
- Реализовать три прохода рендера по AlphaMode:
    1. Opaque (запись в depth, без блендинга).
    2. Mask (discard в фрагментном шейдере при alpha ниже `alpha_cutoff`, запись в depth).
    3. Blend (сортировка прозрачных объектов по дистанции до камеры от дальних к ближним, чтение depth без записи, alpha-blending).

**Автотесты (`cargo test`):**

- Headless-тест загрузчика glTF на минимальном тестовом .glb файле в assets/models/: проверка регистрации подассетов #mesh0/#mat0, числа вершин/индексов, Aabb и корректного инстанцирования в Scene.
- Тест round-trip сериализации сцены с импортированным .glb (проверка, что подассеты #meshN/#matN корректно резолвятся заново при загрузке .ron).
- Тест сортировки очереди прозрачных объектов от дальних к ближним.

**Критерии приёмки:** Модели DamagedHelmet.glb и Sponza.gltf импортируются через Asset Browser, отображаются с normal-картами, мипмапами (без ряби на расстоянии), вырезанной листвой (Mask) и полупрозрачными элементами (Blend), и корректно сохраняются/загружаются в .ron.

**Приёмка интеграции с FerriteCAD.** Достаточно одной сборки с двумя экземплярами одной детали в разных известных положениях. Экспортировать сборку в `FBX 7.4 ASCII`, конвертировать в `GLB` и импортировать в сцену через Asset Browser. Проверить:

1. Контрольный размер 1000 мм в FerriteCAD равен 1 м в сцене движка.
2. Ориентация соответствует исходной: `+Y` направлена вверх, нет лишнего поворота или отражения.
3. Видны оба экземпляра; каждый находится в своём исходном положении, с правильной трансформацией.

### Этап 7a: Камерный Frustum Culling (single / rayon) и GPU Instancing

**Цель:** Ускорить рендер больших сцен через отсечение невидимого и инстансинг без аллокаций на кадр.

- Реализовать в `engine_core` извлечение 6 плоскостей Frustum из матрицы View \* Projection и быструю проверку пересечения с мировым Aabb (построенным по локальному Aabb и RenderGlobalTransform).
- Реализовать камерный Frustum Culling в двух режимах (переключаемых флагом для бенчмарков Этапа 11):
    - Однопоточный режим с записью в один переиспользуемый Vec.
    - Параллельный режим на rayon с заранее выделенным пулом per-chunk буферов (`Vec<Vec<VisibleItem>>`, очищаемых через .clear() перед кадром и заполняемых через `par_iter_mut`() — без `par_iter`().collect() и аллокаций в куче).
- Реализовать GPU Instancing батчер: группировка видимых Opaque и Mask объектов по ключу (MeshHandle, MaterialHandle), запись матриц из RenderGlobalTransform в единый переиспользуемый StorageBuffer / InstanceBuffer и отрисовка каждой группы одним `draw_indexed`(..., 0..`instance_count`).

**Автотесты (`cargo test`):**

- Юнит-тесты `Frustum::intersects_aabb` по всем 6 плоскостям (строго внутри, строго снаружи, пересечение границы).
- Тест эквивалентности однопоточного и rayon per-chunk каллинга на наборе из 1 000 случайных сущностей.
- Тест группировки батчей инстансинга (100 сущностей с 2 разными мешами схлопываются ровно в 2 батча без потерь).

**Критерии приёмки:** При отвороте камеры от объектов счётчик видимых объектов падает; 100 копий одного меша рисуются за 1 draw call; оба режима каллинга дают идентичную картинку.

### Этап 7b: Тени (DirectionalLight + Light Frustum Culling + PCF)

**Цель:** Добавить корректные тени, включая объекты за пределами поля зрения основной камеры.

- Реализовать независимый Light Frustum Culling против ортографического фрустума основного DirectionalLight (никогда не использовать список, отсечённый основной камерой, чтобы тени от объектов за спиной камеры не пропадали).
- Переиспользовать батчер GPU Instancing из Этапа 7a для depth-only теневого прохода в текстуру теней (2048x2048 Depth32Float) с поддержкой `AlphaMode::Mask` (для теней от листвы).
- Добавить в основной PBR-шейдер сэмплирование карты теней с PCF-сглаживанием (3x3) и depth bias / normal offset bias для устранения shadow acne и peter panning. (Тени от PointLight в V1 не реализуются).

**Автотесты (`cargo test`):**

- Тест независимости Light Frustum Culling: объект за спиной основной камеры отсекается камерным фрустумом, но остаётся в списке shadow casters, если попадает во фрустум света.

**Критерии приёмки:** Объекты отбрасывают мягкие тени без заметного shadow acne; тени от объектов позади камеры остаются на полу; 100 копий одного меша рисуются за 1 instanced draw call и в теневом проходе.

### Этап 8: 3D-физика (rapier3d), кинематика, телепортация, интерполяция и дебаг-коллайдеры

**Цель:** Интегрировать 3D-физику с фиксированным шагом, строгим жизненным циклом хэндлов, без визуального дрожания и без зависимости от рендера.

- В `engine_scene` добавить и зарегистрировать в ComponentRegistry:
    - RigidBodyComponent (Dynamic, Fixed, KinematicPositionBased, mass, `linear_damping`, `angular_damping`, `lock_rotations`).
    - ColliderComponent (Cuboid, Ball, Capsule, TriMesh { mesh: `Handle<MeshData>`, `source_mesh_path`: `Option<AssetPath>` }, friction, restitution, `is_sensor`).
    - Служебные рантайм-компоненты: PreviousTransform, PhysicsTeleport.
- В `engine_physics` реализовать PhysicsWorld поверх rapier3d строго по контрактам разделов 4.6 и 4.8:
    - Правило иерархии (RigidBodyComponent только на корневых сущностях; для дочерних — однократный WARN).
    - Запекание Transform.scale в формы коллайдеров (Cuboid/TriMesh покомпонентно; Ball/Capsule по максимальной оси с WARN при неравномерном масштабе).
    - Извлечение вершин и индексов для TriMesh напрямую из `engine_assets`::AssetServer (без зависимостей от `engine_render`).
    - Snapshot для интерполяции: сохранение Transform в PreviousTransform для всех Dynamic и KinematicPositionBased тел в начале каждого фиксированного шага до `on_fixed_update`.
    - Physics Sync IN: динамическое создание хэндлов для новых сущностей/компонентов, удаление осиротевших хэндлов при Despawn/RemoveComponent, обработка PhysicsTeleport (rb.`set_position` + сброс PreviousTransform = Transform), передача Transform в KinematicPositionBased (`set_next_kinematic_position`).
    - Fixed timestep (60 Гц) + Physics Sync OUT (запись поз динамических тел в Transform + TransformDirty) + `update_render_transforms`(alpha) для плавного RenderGlobalTransform для обоих типов подвижных тел (Dynamic и KinematicPositionBased) и их дочерних визуальных узлов.
    - Очередь событий (CollisionStart, CollisionEnd) и raycast(origin, dir, `max_dist`) -> `Option<RaycastHit>`.
- В `engine_render` добавить отладочный wireframe-проход для коллайдеров в Edit Mode (переключается в Toolbar).

**Автотесты (`cargo test`):**

- Headless-тест падения динамического куба под гравитацией на статический пол (Fixed) и остановки на ожидаемой высоте.
- Тест создания TriMesh-коллайдера из `engine_assets`::MeshData с учётом Transform.scale и попадания в него через raycast.
- Тест кинематического тела (KinematicPositionBased) и его интерполяции: перемещение внутри фиксированного тика сдвигает тело в Rapier, толкает лежащий на нём динамический объект и корректно интерполирует RenderGlobalTransform при alpha = 0.5.
- Тест очистки Rapier-хэндлов в рантайме: добавление тела/коллайдера → проверка попадания raycast → Despawn сущности и удаление ColliderComponent у другой сущности → шаг Sync IN → проверка, что raycast больше не попадает, а счётчики хэндлов в PhysicsWorld уменьшились до нуля.
- Тест правила иерархии (RigidBodyComponent на дочерней сущности игнорируется без паники; визуальный ребёнок корневого тела наследует его RenderGlobalTransform).
- Тест интерполяции RenderGlobalTransform при alpha = 0.0, 0.5, 1.0 и тест PhysicsTeleport (мгновенный перенос + сброс PreviousTransform).
- Тест генерации событий CollisionStart и CollisionEnd.

**Критерии приёмки:** Кубы, сферы и кинематические платформы корректно взаимодействуют с полом и TriMesh-рельефом, плавно движутся без микрорывков при 120+ FPS рендера, коллайдеры видны в wireframe-режиме редактора, а при нажатии Stop сцена полностью откатывается.

### Этап 9: Скриптинг на Luau (mlua) и каркас цикла симуляции `engine_game`

**Цель:** Подключить быстрый и безопасный слой игровой логики на Luau и собрать единый headless-цикл `engine_game`::Simulation по разделу 4.8.

- Добавить и зарегистрировать в ComponentRegistry компонент ScriptComponent { path: String }.
- В `engine_scripting` инициализировать `mlua::Lua` с фичей luau и включить песочницу (lua.sandbox(true)).
- Реализовать CommandBuffer с поддержкой резервирования Uuid в Scene.`spawn_empty` и постановки в очередь последующих мутаций для ещё не созданного Uuid (раздел 4.7).
- Реализовать Luau API (передача лёгкого EntityHandle(Uuid) без тяжёлых аллокаций на кадр, с безопасной обработкой удалённых сущностей):
    - Хуки: `on_start`(self), `on_update`(self, dt), `on_fixed_update`(self, dt), `on_collision_enter`(self, `other_id`), `on_collision_exit`(self, `other_id`), `on_late_update`(self, dt), `on_reload`(self).
    - Entity: `is_valid`(), `get_position`(), `get_world_position`(), `get_render_position`(), `set_position`(x, y, z) (локальные координаты; выставляет TransformDirty и PhysicsTeleport для подвижных физических тел), translate(dx, dy, dz), `get_rotation_euler`(), `set_rotation_euler`(x, y, z), `apply_impulse`(x, y, z), `set_linear_velocity`(x, y, z), destroy().
    - Input: `is_key_down`(key), `is_key_just_pressed`(key), `get_mouse_delta`().
    - Scene: `find_by_name`(name), `spawn_empty`(name) (резервирует Uuid), raycast(ox, oy, oz, dx, dy, dz, `max_dist`).
    - Log: info(msg), warn(msg), error(msg) → отправка в tracing.
- Реализовать изоляцию ошибок (faulted = true) и Hot-Reload через notify по папке assets/scripts/ с сохранением self.state и вызовом `on_reload`(self).
- В `engine_game` реализовать Simulation с методами tick(`raw_dt`) и `tick_paused`(), строго реализующими расписание раздела 4.8, и переключить Play/Paused Mode в `engine_editor` на использование `engine_game`::Simulation.

**Автотесты (`cargo test` — включая сквозные тесты в `engine_game`):**

- Headless-тест цикла Luau-скрипта: `on_start` инициализирует self.state, `on_update` двигает сущность, Transform обновляется, а `propagate_transforms` обновляет GlobalTransform и RenderGlobalTransform.
- Тест `get_world_position`() до шага 4: родитель сдвигается в `on_update`, дочерний скрипт в том же тике вызывает `get_world_position`() и получает актуальную мировую позицию с учётом сдвига родителя.
- Тест мёртвого EntityHandle: скрипт сохраняет ссылку на сущность, после её удаления entity:`is_valid`() возвращает false, entity:`get_position`() возвращает nil, entity:`set_position`(0, 0, 0) выполняется как no-op с однократным WARN, а скрипт остаётся активным (faulted == false).
- Тест отложенного Scene.`spawn_empty`: скрипт создаёт сущность e = Scene.`spawn_empty`("Bullet"), в том же тике вызывает e:`set_position`(1, 2, 3) и проверяет, что Scene.`find_by_name`("Bullet") в этом же тике возвращает nil, а сразу после `CommandBuffer::flush` сущность существует в Scene с позицией (1, 2, 3).
- Сквозной тест `engine_game`::Simulation: телепортация и удаление физического тела из Luau (`set_position` перемещает тело в PhysicsWorld, а destroy() удаляет его Rapier-хэндлы), плюс тест `Simulation::tick_paused`() (проверка заморозки интерполированных поз).
- Тест изоляции ошибок: ошибка в `on_update` логируется ровно 1 раз за 10 тиков, скрипт переходит в faulted = true.
- Тест Hot-Reload: обновление кода меняет поведение `on_update`, сохраняет self.state и снимает faulted после исправления ошибки.

**Критерии приёмки:** К игроку в сцене привязан player.luau (движение WASD + прыжок через импульс + рейкаст проверки земли); правка скорости в файле применяется на лету; синтаксическая ошибка выводится один раз в Console и не вешает редактор.

### Этап 10: Picking, 3D-гизмо, профайлер и Standalone Runtime

**Цель:** Довести UX редактора до практичного уровня и собрать чистый бинарник игры на базе `engine_game`::Simulation.

- Выбор объектов кликом во вьюпорте (Picking): По ЛКМ в Viewport (если не активен гизмо и не зажата ПКМ) пускать луч через EditorCamera против мировых Aabb видимых сущностей (построенных по RenderGlobalTransform, с уточнением по треугольникам меша из `engine_assets` при пересечении Aabb) и выделять ближайшую сущность.
- 3D-гизмо трансформации: Интегрировать transform-gizmo-egui (режимы Translate / Rotate / Scale по W / E / R, локальные/мировые оси) с записью изменений в UndoStack по завершении перетаскивания (и выставлением TransformDirty + PhysicsTeleport в Play/Paused Mode).
- Панель профилирования (Stats Panel): Отображение FPS, общего времени кадра (ms), времени CPU-стадий (иерархия, камерный каллинг, теневой каллинг, физика, Luau, подготовка буферов), количества draw calls, общего числа сущностей и числа видимых инстансов.
- Standalone Runtime (`engine_runtime`):
    - Принимает путь к .ron сцене через аргумент командной строки (или дефолтный assets/scenes/main.ron).
    - Переиспользует `engine_render`::GpuContext напрямую в surface окна (без offscreen-вьюпорта и без egui) и вызывает `engine_game`::`Simulation::tick`(dt) на каждом кадре.
    - Проверить через cargo tree -p `engine_runtime`, что egui и transform-gizmo-egui полностью отсутствуют в дереве зависимостей.

**Автотесты (`cargo test`):**

- Юнит-тест лучевого picking'а (`ray_intersects_aabb`, `ray_intersects_triangle` и выбор ближайшего объекта из нескольких перекрывающихся по лучу).

**Критерии приёмки:** В редакторе собирается тестовая мини-игра (уровень из .glb, физические объекты, игрок на Luau, тени), сохраняется в .ron и запускается через cargo run --release -p `engine_runtime` -- assets/scenes/main.ron.

### Этап 11: Бенчмарки производительности и стресс-тестирование

**Цель:** Подтвердить целевую производительность объективными замерами по CPU, аллокациям и GPU.

- Создать criterion-бенчмарки в `engine_scene` и `engine_render` (CPU-часть):
    - `propagate_transforms` на 50 000 и 100 000 сущностях (отдельно: 100% статика с dirty-флагами и 100% движущиеся объекты с глубиной иерархии 4).
    - Frustum Culling + группировка батчей GPU Instancing на 50 000 и 100 000 сущностях: сравнить однопоточную версию и параллельную версию на rayon с per-chunk буферами, выбрать более быструю по умолчанию.
- Добавить автотесты с counting allocator, подтверждающие 0 аллокаций в куче на повторном кадре (после прогрева буферов) отдельно для:
    - `propagate_transforms`;
    - однопоточного Frustum Culling + Batching;
    - параллельного rayon per-chunk Frustum Culling + Batching.
- Создать процедурный стресс-генератор сцены (флаг --stress 50000 в `engine_runtime`): 50 000–100 000 статических и движущихся инстансов с PBR-освещением, 4x MSAA и тенями.
- Провести замер в релизном профиле (--release, lto = "thin", codegen-units = 1) и зафиксировать результаты в BENCHMARKS.md с точным указанием железа (CPU, GPU, драйвер, ОС, разрешение).

**Целевые метрики V1:**

- CPU-бюджет (`propagate_transforms` + камерный и теневой culling + сборка буферов инстансинга) на 50 000 сущностях в --release: менее 4 мс.
- Аллокации в куче в горячих функциях обхода сцены и обоих путях каллинга после прогрева буферов: 0.
- GPU-рендер стресс-сцены на 50 000 инстансов в `engine_runtime` --release: не ниже 60 FPS в 1080p на дискретной GPU среднего класса.

### Этап 12 (V1.5 / Расширение рендера): Каскадные тени (CSM)

**Цель:** Улучшить качество теней на больших открытых 3D-сценах без артефактов на дальних дистанциях.

- Расширить Directional Shadow Mapping до 3–4 каскадов (Texture2DArray глубины) с логарифмически-линейным разбиением фрустума камеры (PSSM) и независимым Light Frustum Culling на каждый каскад.
- Реализовать стабилизацию текселей теней (snapping матрицы света к сетке текселей) для устранения мерцания краёв при движении камеры.
- Добавить в PBR-шейдер выбор каскада по глубине фрагмента и плавное смешивание (cascade blending) на границах.

**Автотесты (`cargo test`):**

- Тест вычисления границ каскадов, ортографических проекций света и стабилизации текселей для произвольных положений камеры.

**Критерии приёмки:** На сцене размером 200x200 метров тени чёткие вблизи камеры и покрывают весь горизонт без резких швов и дрожания краёв при вращении камеры.

### Этап 13 (V2 / Расширение логики): Визуальные блюпринты поверх Luau

**Цель:** Добавить визуальное программирование, полностью переиспользующее `engine_scripting`.

- Подобрать совместимый с текущей версией egui крейт редактора графа нод (например, egui-snarl или аналог) и добавить вкладку редактора графа в `engine_editor`.
- Определить сериализуемый формат графа (.bp.ron) и базовые ноды:
    - События (OnStart, OnUpdate, OnFixedUpdate, OnCollisionEnter).
    - Переменные состояния (GetState / SetState, маппятся в self.state).
    - Математика, сравнения, ветвление (Branch / If).
    - Действия над сущностью и физикой (Translate, SetPosition, ApplyImpulse, IsKeyDown, Log).
- Реализовать детерминированный транспилятор графа в читаемый .luau-код: при сохранении .bp.ron генерируется .luau-файл, который автоматически подхватывается системой Hot-Reload в `engine_scripting`.

**Автотесты (`cargo test`):**

- Тест транспиляции тестового графа в .luau и успешной компиляции/выполнения сгенерированного кода в headless mlua VM.

**Критерии приёмки:** В редакторе можно собрать логику движения объекта нодами, сохранить граф — и объект сразу начинает управляться в Play Mode через сгенерированный Luau-скрипт.
