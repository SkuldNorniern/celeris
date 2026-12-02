#[derive(Clone, Debug, PartialEq)]
pub struct Selector {
    pub components: Vec<SelectorComponent>,
    pub specificity: Specificity,
}

#[derive(Clone, Debug, PartialEq)]
pub enum SelectorComponent {
    Type(String),
    Id(String),
    Class(String),
    Universal,
    Descendant,
    Child,
    Adjacent,
    /// `~`: any earlier sibling.
    Sibling,
    PseudoClass(String), // :hover, :active, :first-child, etc.
    PseudoElement(String), // ::before, ::after
    Attribute(String, Option<String>), // [attr], [attr=value], [attr~=value], etc.
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Specificity(pub u32, pub u32, pub u32);

impl Selector {
    pub fn new(components: Vec<SelectorComponent>) -> Self {
        let specificity = Self::calculate_specificity(&components);
        Self {
            components,
            specificity,
        }
    }

    fn calculate_specificity(components: &[SelectorComponent]) -> Specificity {
        let mut ids = 0;
        let mut classes = 0;
        let mut types = 0;

        for component in components {
            match component {
                SelectorComponent::Id(_) => ids += 1,
                SelectorComponent::Class(_) | SelectorComponent::Attribute(_, _) | SelectorComponent::PseudoClass(_) => classes += 1,
                SelectorComponent::Type(_) | SelectorComponent::PseudoElement(_) => types += 1,
                _ => {}
            }
        }

        Specificity(ids, classes, types)
    }
}

impl Selector {
    /// The selector as CSS text, with single spaces between its parts.
    pub fn text(&self) -> String {
        let mut out = String::new();
        for component in &self.components {
            match component {
                SelectorComponent::Type(name) => out.push_str(name),
                SelectorComponent::Id(name) => out.push_str(&format!("#{name}")),
                SelectorComponent::Class(name) => out.push_str(&format!(".{name}")),
                SelectorComponent::Universal => out.push('*'),
                SelectorComponent::Descendant => out.push(' '),
                SelectorComponent::Child => out.push_str(" > "),
                SelectorComponent::Adjacent => out.push_str(" + "),
                SelectorComponent::Sibling => out.push_str(" ~ "),
                SelectorComponent::PseudoClass(name) | SelectorComponent::PseudoElement(name) => out.push_str(name),
                SelectorComponent::Attribute(name, Some(value)) => out.push_str(&format!("[{name}={value}]")),
                SelectorComponent::Attribute(name, None) => out.push_str(&format!("[{name}]")),
            }
        }
        out.split_whitespace().collect::<Vec<_>>().join(" ")
    }
}
