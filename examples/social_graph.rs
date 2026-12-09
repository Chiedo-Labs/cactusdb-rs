//! A small social graph: create it, then query it with typed rows (blocking).
//!
//! ```text
//! docker run --rm -p 7687:7687 cactuzdb/cactusdb:dev
//! cargo run --example social_graph
//! ```

use cactusdb::Client;

fn main() -> Result<(), cactusdb::Error> {
    // Connect to CactusDB (no authentication: the `:dev` image)
    let uri = std::env::var("CACTUSDB_URI").unwrap_or_else(|_| "cactus://127.0.0.1:7687".into());
    let mut builder = Client::builder().uri(uri);
    if let (Ok(user), Ok(pass)) = (
        std::env::var("CACTUSDB_USER"),
        std::env::var("CACTUSDB_PASSWORD"),
    ) {
        builder = builder.credentials(user, pass);
    }
    let client = builder.build()?;

    // Select the social graph, and start from an empty one so the example can be run again
    let graph = client.select_graph("social");
    graph.query("MATCH (n) DETACH DELETE n").run()?;

    let create_query = r#"
CREATE (alice:User {id: 1, name: "Alice", email: "alice@example.com"})
CREATE (bob:User {id: 2, name: "Bob", email: "bob@example.com"})
CREATE (charlie:User {id: 3, name: "Charlie", email: "charlie@example.com"})

CREATE (post1:Post {id: 101, content: "Hello World!", date: 1701388800})
CREATE (post2:Post {id: 102, content: "Graph Databases are awesome!", date: 1701475200})

CREATE (alice)-[:FRIENDS_WITH {since: 1640995200}]->(bob)
CREATE (bob)-[:FRIENDS_WITH {since: 1684108800}]->(charlie)
CREATE (alice)-[:CREATED {time: 1701388800}]->(post1)
CREATE (bob)-[:CREATED {time: 1701475200}]->(post2)
"#;

    let summary = graph.query(create_query).run()?;
    println!(
        "Graph created successfully! ({} nodes, {} relationships)",
        summary.counters.nodes_created, summary.counters.relationships_created
    );

    let query1 = r#"
MATCH (alice:User {name: "Alice"})-[:FRIENDS_WITH]->(friend)
RETURN friend.name AS Friend
"#;

    let result1 = graph.ro_query(query1).execute()?;

    println!("Alice's friends:");

    for row in result1 {
        let row = row?;
        let friend: String = row.get("Friend")?;
        println!("{friend}");
    }

    let query2 = r#"
MATCH (bob:User {name: "Bob"})-[:CREATED]->(post:Post)
RETURN post.content AS PostContent
"#;

    let result2 = graph.ro_query(query2).execute()?;

    println!("Posts created by Bob:");

    for row in result2 {
        let row = row?;
        let content: String = row.get("PostContent")?;
        println!("{content}");
    }
    Ok(())
}
