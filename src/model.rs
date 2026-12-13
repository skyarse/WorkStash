use std::fmt;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum EntryKind {
    Note,
    Prompt,
    Credential,
    Joplin,
    Workflow,
    Table,
    Skill,
    Folder,
    Document,
    File,
}

impl EntryKind {
    pub const ALL: [Self; 10] = [
        Self::Note,
        Self::Prompt,
        Self::Credential,
        Self::Joplin,
        Self::Workflow,
        Self::Table,
        Self::Skill,
        Self::Folder,
        Self::Document,
        Self::File,
    ];

    pub fn as_db_str(self) -> &'static str {
        match self {
            Self::Note => "note",
            Self::Prompt => "prompt",
            Self::Credential => "credential",
            Self::Joplin => "joplin",
            Self::Workflow => "workflow",
            Self::Table => "table",
            Self::Skill => "skill",
            Self::Folder => "folder",
            Self::Document => "document",
            Self::File => "file",
        }
    }

    pub fn from_db_str(raw: &str) -> Self {
        match raw {
            "note" | "Заметка" => Self::Note,
            "prompt" | "Промпт" => Self::Prompt,
            "credential" | "Credential" => Self::Credential,
            "joplin" | "Joplin" => Self::Joplin,
            "workflow" | "Workflow" => Self::Workflow,
            "table" | "Таблица" => Self::Table,
            "skill" | "Навык" => Self::Skill,
            "folder" | "Папка" => Self::Folder,
            "document" | "Документ" => Self::Document,
            _ => Self::File,
        }
    }

    pub fn display_name(self) -> &'static str {
        match self {
            Self::Note => "Текстовая запись",
            Self::Prompt => "Промпт",
            Self::Credential => "Карточка доступа",
            Self::Joplin => "Joplin",
            Self::Workflow => "Workflow",
            Self::Table => "Таблица",
            Self::Skill => "Навык",
            Self::Folder => "Папка",
            Self::Document => "Документ",
            Self::File => "Файл",
        }
    }

    pub fn tab_name(self) -> &'static str {
        match self {
            Self::Note => "Текстовые записи",
            Self::Prompt => "Промпты",
            Self::Credential => "Доступы",
            Self::Joplin => "Joplin",
            Self::Workflow => "Workflow",
            Self::Table => "Таблицы",
            Self::Skill => "Навыки",
            Self::Folder => "Папки",
            Self::Document => "Документы",
            Self::File => "Файлы",
        }
    }

    pub fn is_text(self) -> bool {
        matches!(
            self,
            Self::Note | Self::Prompt | Self::Joplin | Self::Document | Self::Skill
        )
    }

    pub fn is_editable(self) -> bool {
        matches!(
            self,
            Self::Note | Self::Prompt | Self::Credential | Self::Joplin
        )
    }

    pub fn supports_markdown(self) -> bool {
        matches!(
            self,
            Self::Note | Self::Prompt | Self::Joplin | Self::Document | Self::Skill
        )
    }
}

impl fmt::Display for EntryKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.display_name())
    }
}

#[derive(Clone, Debug)]
pub struct EntrySummary {
    pub id: i64,
    pub section: i64,
    pub kind: EntryKind,
    pub title: String,
    pub asset: Option<String>,
    pub source: Option<String>,
    pub token: String,
    pub favorite: bool,
    pub created_at: i64,
    pub updated_at: i64,
    pub tags: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkflowCredential {
    pub name: String,
    pub cred_type: String,
    pub cred_id: String,
}

#[derive(Clone, Debug)]
pub struct JoplinAttachment {
    pub item_id: String,
    pub filename: String,
    pub asset: Option<String>,
}

#[derive(Clone, Debug)]
pub struct JoplinMeta {
    pub batch: String,
    pub is_todo: bool,
    pub todo_completed: bool,
    pub is_html: bool,
    pub is_encrypted: bool,
    pub props: Vec<(String, String)>,
    pub attachments: Vec<JoplinAttachment>,
}

#[derive(Clone, Debug)]
pub struct SkillMeta {
    pub name: Option<String>,
    pub description: Option<String>,
    pub files: Vec<String>,
}

#[derive(Clone, Debug)]
pub struct EntryRevision {
    pub id: i64,
    pub title: String,
    pub diff_summary: String,
    pub created_at: i64,
}

#[derive(Clone, Debug)]
pub struct EntryDetail {
    pub summary: EntrySummary,
    pub body: String,
    pub workflow_creds: Vec<WorkflowCredential>,
    pub joplin: Option<JoplinMeta>,
    pub skill: Option<SkillMeta>,
    pub revisions: Vec<EntryRevision>,
}

#[derive(Clone, Debug)]
pub struct N8nProfile {
    pub id: i64,
    pub name: String,
    pub base_url: String,
    pub credential_token: Option<String>,
}

#[derive(Clone, Debug)]
pub struct DraftRecord {
    pub section: i64,
    pub kind: EntryKind,
    pub title: String,
    pub body: String,
    pub tags: String,
}
