use laravel_capabilities::prelude::*;

struct User;

impl Actor for User {
    fn actor_id(&self) -> String {
        "1".to_string()
    }
}

#[derive(Serialize, Deserialize, JsonSchema)]
struct Input {
    message: String,
}

#[derive(Serialize, JsonSchema)]
struct Output {
    message: String,
}

struct Echo;

impl Capability<User> for Echo {
    const NAME: &'static str = "echo";
    const DESCRIPTION: &'static str = "Says who may call it nowhere.";
    type Input = Input;
    type Output = Output;

    async fn run(&self, _cx: &Invocation<User>, input: Input) -> Result<Output, DomainError> {
        Ok(Output { message: input.message })
    }
}

fn main() {}
