//! 外部通知模型与 WinX 原生 Toast 渲染器之间的窄契约。
//!
//! 调用方拥有 Toast 注册表、规范化与淘汰规则，只把当前完整有序列表 + 锚点交给
//! WinX 渲染；WinX 在独立 UI 线程里完成排队、计时、悬停暂停、弹性动画与命中测试，
//! 并通过回调把动作/移除事件送回调用方（调用方再执行对应业务动作并更新列表）。

/// toast 的语义类型，决定图标、配色与默认时长。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum WinxToastKind {
    #[default]
    Info,
    Success,
    Warning,
    Error,
    Loading,
}

/// toast 停靠的屏幕角落。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum WinxToastAnchor {
    TopLeft,
    TopRight,
    BottomLeft,
    #[default]
    BottomRight,
}

impl WinxToastAnchor {
    pub fn is_top(self) -> bool {
        matches!(self, Self::TopLeft | Self::TopRight)
    }

    pub fn is_left(self) -> bool {
        matches!(self, Self::TopLeft | Self::BottomLeft)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WinxToastAction {
    /// 按钮文案。
    pub label: String,
    /// 点击后经 `WinxToastEvent::Action` 回传的 id。
    pub action_id: String,
}

/// 一条待渲染的已规范化通知。
#[derive(Clone, Debug, PartialEq)]
pub struct WinxToastItem {
    pub id: String,
    pub kind: WinxToastKind,
    pub title: String,
    pub description: Option<String>,
    /// 可选自定义图标：`data:image/...;base64,...` 或 `http(s)://` 图片地址。
    ///
    /// WinX 在后台线程解析、缩放并裁剪为圆角磁贴；加载中或失败时回退到 `kind` 默认图标。
    pub icon: Option<String>,
    /// None 表示常驻。
    pub duration_ms: Option<u64>,
    pub dismissible: bool,
    pub progress: Option<f32>,
    pub action: Option<WinxToastAction>,
    /// 点击整张卡片时回传的 action id。
    pub click_action_id: Option<String>,
    pub key: Option<String>,
    /// 每次内容变化由调用方 +1；变化时重置计时与进度动画。
    pub version: u64,
    /// 最近更新时间（毫秒时间戳），排队超过 15 秒未轮到的条目会被丢弃。
    pub updated_at_ms: u64,
}

/// WinX 渲染器 -> 调用方的事件。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WinxToastEvent {
    /// 请求调用方从通知列表移除该条（超时自动关闭、点击关闭按钮、点击动作后的收尾）。
    Dismiss { id: String },
    /// 点击动作按钮或可点击卡片：调用方应执行对应动作并移除该条。
    Action {
        id: String,
        action_id: String,
        key: Option<String>,
    },
    /// 点击“还有 N 条通知”胶囊：调用方移除这些排队中的条目。
    ClearQueue { ids: Vec<String> },
}
