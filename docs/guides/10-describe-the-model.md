# Describe the model

Datasets hold rows; people think in customers, orders and branches. A
**model** (an ontology) says which business object each dataset holds,
which column tells them apart, the other words people use for them, and
how they link. People see it on the **Model** page; AI assistants read it
with the `describe_model` tool, so a question about "clients" finds the
customers, and orders are joined to customers by the right column.

## Write it

An administrator writes the model in a file, for example `ontology.toml`
beside `beam.toml`, and names it there:

```toml
ontology = "ontology.toml"
```

Start from `ontology.example.toml`. It has two parts.

**Objects.** One per dataset: the dataset, the column whose value each row
has on its own (the key), and optionally a label, other words for it and a
description.

```toml
[[object]]
name = "Customer"
dataset = "customers"
key = "customer_id"
synonyms = ["client", "account"]
description = "A person or company that buys from us."
```

**Links.** Each row of one object names one of another, in a column:

```toml
[[link]]
name = "placed_by"
from = "Order"
to = "Customer"
column = "customer_id"
```

## Joined datasets

Each link adds a dataset that joins the two, named after them:
`orders_with_customers` holds every order with its customer's columns,
named after the object (`customer_name`, `customer_team`). It works
everywhere a dataset does: the table and chart, the profile, Excel and
Power BI, the API, AI assistants and watches. Everyone who can see the
two datasets can see it.

- Every order appears once, in its own order. If a customer key repeats,
  the first of its rows in the data is used, the same one every time,
  and the joined dataset's page, and AI assistants reading its rows,
  say how many rows repeat a key. An order whose customer is missing
  keeps empty values.
- When both datasets are kept as fast copies, so is the join, so it
  reads as quickly as either of them. It is made again when either file
  changes and the server restarts.
- A looked-up column that would have the same name as one of the
  dataset's own (an order that already has `customer_name`) is refused,
  rather than renamed where nobody would notice.
- The join is made when the server starts, before it accepts visitors;
  very large datasets make the start slower the first time.
- A joined name may not be the name of anyone's upload: descriptions,
  verified questions and watches are kept by name, so the new dataset,
  which everyone sees, would show what the upload's owner wrote about
  their private data. The server refuses to start and names the upload.
- Two links between the same pair of objects need their own names; give
  one with `joined`:

```toml
[[link]]
name = "shipped_to"
from = "Order"
to = "Customer"
column = "ship_to_id"
joined = "orders_with_ship_to"
```

## Metrics

A metric is a business figure defined once, so everyone, and every AI
assistant, gets the same number for "revenue":

```toml
[[metric]]
name = "revenue"
object = "Order"
aggregate = "sum"        # count, sum, avg, min or max
column = "amount"        # a number column; not used by count
label = "Revenue"
description = "All orders, before refunds."
```

A metric is one of five aggregates over one number column of an object.
Nothing else can be written, so a metric is always plain to read and can
never become arbitrary code. The Model page shows each metric's
definition and current value. Assistants use the `get_metric` tool, which
works it out by its definition, in total or split by a column or period,
and filtered.

## Rules

A rule says what correct data looks like, so problems show up before
anyone relies on the numbers. There are four kinds, modelled on the W3C
SHACL standard for data validation:

| `check` | Means | Settings |
| --- | --- | --- |
| `present` | the column is never empty | none |
| `between` | numbers are within the limits | `min`, `max` or both |
| `one_of` | text, when given, is one of a list | `values` (1 to 100) |
| `unique` | no value appears twice | none |

```toml
[[rule]]
name = "sensible_amounts"
object = "Order"
column = "amount"
check = "between"
min = 0
max = 100000
description = "Larger orders are entered by hand and checked."
```

The Model page shows each rule in plain words and how many rows break
it. Only the count is shown, never the values themselves. Rules cover
the datasets in `beam.toml`, which do not change while the server runs,
so they are checked once after each start. For data that changes, such
as uploads, use watches.

## What is checked

When the server starts, the model must be exact; otherwise Open Beam
refuses to start and lists every problem:

- every dataset, column and object it names exists (nothing is guessed);
- it names only datasets from `beam.toml`: uploads are private, and a
  model shown to everyone must not reveal them;
- each dataset describes one object, and each word (name, label or
  synonym) means one object only, so nobody, person or assistant, has to
  guess which is meant;
- a link joins like values: numbers to numbers, text to text, and never
  an object to itself;
- each joined dataset has a name of its own, not already a dataset's;
- descriptions are plain text of reasonable length.

The **Model** page then checks the model against the data, and again
whenever datasets change:

- **Each of N rows has its own key**, or how many keys repeat or are
  empty. A key that repeats cannot tell objects apart.
- **All N point to one**, or how many rows of a link point to nothing:
  an order naming a customer who is not in the customers dataset.

Each link is read both ways: "Each Order names one Customer in
customer_id" and "One Customer can be named by any number of Order rows,
or by none", since how many, each way, is what people most often misread.
Under each object, **Example rows** shows a few real rows, and under each
rule that some rows break, **First breaking rows** shows which, so a
definition can be matched to the data. These come only from datasets in
`beam.toml`, which every account can already read.

## Where people see it

The model is not only for the Model page. Every table and chart page of a
dataset the model describes opens with one line, such as "Each row is one
Customer, told apart by customer_id", and a fold with the other names,
links, metrics and rules that concern it. The Learn page has a section,
**Understand the model**, for everyone, whose lessons open the Model page
at the part they explain.

## Suggestions

The Model page, and every preview of a change, also lists **suggestions**:
an object, link, metric or rule with no description, or one whose
description only repeats its name, and object names that read as a state
of something ("ActiveCustomer") rather than a kind of thing, which usually
fits better as a rule or a filter, and text that reads like an order to an
AI assistant ("ignore previous instructions"): assistants are told model
text is data, but a description should say what the data is. Suggestions
never stop a change.
Descriptions matter because they are what people and AI assistants read
to tell things apart.

## Change it on a page

Administrators see **Edit the model** on the Model page when the server
was started with an `ontology` file. Nothing changes until the last step:

1. **Edit** shows the file as it is now.
2. **Preview change** runs every start-up check above and, when the model
   is sound, lists what applying it does: each object, link, metric and
   rule added, changed or removed, and each joined dataset made, made
   again or removed. A removed joined dataset shows how many descriptions,
   verified questions and watches go with it. Under **The numbers,
   before and after**, the preview works out on the data now what the
   change would move: each metric's value, each rule's breaking rows,
   each object's keys and each link's rows pointing nowhere. A metric,
   rule, object or link that keeps its name but would count something
   else is marked **Same name, new meaning**: everyone and every AI
   assistant using that name gets the new number, so read it twice.
3. **Apply change** makes the new model live at once, with no restart,
   and saves the file. If any step fails, such as a joined dataset that
   cannot be made or a file that cannot be saved, everything is put back
   as it was.

A preview made before the file changed, by another administrator or by
hand, is refused: preview again to see the change against what is there
now. Only one change applies at a time. What was written about a removed
joined dataset is deleted with it, so it can never reappear on a later
dataset of the same name. The same goes for a joined dataset made again
from a new link: its descriptions, verified questions and watches
described the old data, so the preview lists them and applying removes
them.

## Where it comes from

The design takes ideas, not code, from open projects: object types with a
key and checked links in the style of typed graph schemas, a closed-world
check that rejects any undeclared name, and a short reason on every link.
It uses the W3C SKOS idea of preferred and alternative labels for
synonyms. Its four rule kinds are the core of W3C SHACL.
