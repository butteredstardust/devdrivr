import { describe, expect, it } from 'vitest'
import { detectApiImportFormat, importApiSpec } from '@/lib/api-import'

describe('api import parser', () => {
  it('imports nested Postman collection requests', async () => {
    const result = await importApiSpec({
      filename: 'collection.json',
      content: JSON.stringify({
        info: {
          name: 'Example API',
          schema: 'https://schema.getpostman.com/json/collection/v2.1.0/collection.json',
        },
        auth: {
          type: 'apikey',
          apikey: [
            { key: 'key', value: 'X-API-Key' },
            { key: 'value', value: '{{apiKey}}' },
            { key: 'in', value: 'header' },
          ],
        },
        item: [
          {
            name: 'Users',
            item: [
              {
                name: 'Create user',
                request: {
                  method: 'POST',
                  url: '{{baseUrl}}/users',
                  header: [{ key: 'Content-Type', value: 'application/json' }],
                  body: { mode: 'raw', raw: '{"name":"Ada"}' },
                  auth: {
                    type: 'bearer',
                    bearer: [{ key: 'token', value: '{{token}}' }],
                  },
                },
              },
              {
                name: 'List users',
                request: {
                  method: 'GET',
                  url: '{{baseUrl}}/users',
                  header: [],
                },
              },
            ],
          },
        ],
      }),
    })

    expect(result.format).toBe('postman')
    expect(result.collections.map((collection) => collection.name)).toEqual(['Example API / Users'])
    expect(result.requests[0]).toMatchObject({
      name: 'Create user',
      method: 'POST',
      url: '{{baseUrl}}/users',
      bodyMode: 'json',
      auth: { type: 'bearer', token: '{{token}}' },
    })
    expect(result.requests[1]?.headers).toContainEqual({
      key: 'X-API-Key',
      value: '{{apiKey}}',
      enabled: true,
      sensitive: true,
    })
  })

  it('marks custom query API keys in Postman requests', async () => {
    const result = await importApiSpec({
      filename: 'collection.json',
      content: JSON.stringify({
        info: {
          name: 'Examples',
          schema: 'https://schema.getpostman.com/json/collection/v2.1.0/collection.json',
        },
        item: [
          {
            name: 'Read pets',
            request: {
              method: 'GET',
              url: 'https://example.test/pets?view=compact',
              auth: {
                type: 'apikey',
                apikey: [
                  { key: 'key', value: 'custom key' },
                  { key: 'value', value: 'fixture-value' },
                  { key: 'in', value: 'query' },
                ],
              },
            },
          },
        ],
      }),
    })
    expect(result.requests[0]).toMatchObject({
      url: 'https://example.test/pets?view=compact&custom%20key=fixture-value',
      sensitiveQueryParams: ['custom key'],
    })
  })

  it('imports OpenAPI operations from YAML', async () => {
    const result = await importApiSpec({
      filename: 'openapi.yaml',
      content: `
openapi: 3.0.3
info:
  title: Petstore
servers:
  - url: https://api.example.com
security:
  - ApiKey: []
components:
  securitySchemes:
    ApiKey:
      type: apiKey
      in: header
      name: X-API-Key
paths:
  /pets/{id}:
    get:
      tags: [pets]
      summary: Get pet
      parameters:
        - in: query
          name: include
          required: true
          schema: { type: string }
    post:
      tags: [pets]
      operationId: updatePet
      requestBody:
        content:
          application/json:
            example:
              name: Luna
`,
    })

    expect(result.format).toBe('openapi')
    expect(result.requests).toHaveLength(2)
    expect(result.requests[0]).toMatchObject({
      name: 'Get pet',
      method: 'GET',
      url: 'https://api.example.com/pets/{{id}}?include={{include}}',
      collectionKey: 'pets',
    })
    expect(result.requests[0]?.headers).toContainEqual({
      key: 'X-API-Key',
      value: '{{ApiKey}}',
      enabled: true,
      sensitive: true,
    })
    expect(result.requests[1]).toMatchObject({
      name: 'updatePet',
      method: 'POST',
      bodyMode: 'json',
    })
    expect(result.requests[1]?.body).toContain('"name": "Luna"')
  })

  it('honors OpenAPI operation security overrides and skips optional query params', async () => {
    const result = await importApiSpec({
      filename: 'openapi.json',
      content: JSON.stringify({
        openapi: '3.0.3',
        info: { title: 'Security API' },
        security: [{ BearerAuth: [] }],
        components: {
          securitySchemes: {
            BearerAuth: { type: 'http', scheme: 'bearer' },
          },
        },
        paths: {
          '/public': {
            get: {
              security: [],
              parameters: [
                { in: 'query', name: 'optional', schema: { type: 'string' } },
                { in: 'query', name: 'required', required: true, schema: { type: 'string' } },
              ],
            },
          },
        },
      }),
    })

    expect(result.requests[0]).toMatchObject({
      auth: { type: 'none' },
      url: '{{baseUrl}}/public?required={{required}}',
    })
  })

  it('imports AsyncAPI HTTP bindings and skips non-HTTP operations', async () => {
    const result = await importApiSpec({
      filename: 'asyncapi.yaml',
      content: `
asyncapi: 2.6.0
info:
  title: Events API
servers:
  prod:
    url: https://events.example.com
channels:
  /events:
    publish:
      operationId: CreateEvent
      bindings:
        http:
          method: POST
      message:
        payload:
          type: object
          properties:
            name: { type: string }
  /ignored:
    publish:
      operationId: Ignored
`,
    })

    expect(result.format).toBe('asyncapi')
    expect(result.requests).toHaveLength(1)
    expect(result.requests[0]).toMatchObject({
      name: 'CreateEvent',
      method: 'POST',
      url: 'https://events.example.com/events',
    })
    expect(result.warnings[0]).toContain('no HTTP binding')
  })

  it('imports protobuf google.api.http annotations', async () => {
    const result = await importApiSpec({
      filename: 'users.proto',
      content: `
syntax = "proto3";
package demo.users;

service Users {
  rpc GetUser (GetUserRequest) returns (User) {
    option (google.api.http) = {
      get: "/v1/users/{id}"
    };
  }
  rpc CreateUser (CreateUserRequest) returns (User) {
    option (google.api.http) = {
      post: "/v1/users"
      body: "*"
    };
  }
  rpc Internal (GetUserRequest) returns (User);
}

message GetUserRequest {
  string id = 1;
}

message CreateUserRequest {
  string name = 1;
  int32 age = 2;
  repeated string tags = 3;
}
`,
    })

    expect(result.format).toBe('protobuf')
    expect(result.collections[0]?.name).toBe('demo.users.Users')
    expect(result.requests).toHaveLength(2)
    expect(result.requests[0]).toMatchObject({
      name: 'GetUser',
      method: 'GET',
      url: '{{baseUrl}}/v1/users/{{id}}',
      bodyMode: 'none',
    })
    expect(result.requests[1]?.body).toContain('"name": ""')
    expect(result.requests[1]?.body).toContain('"tags": []')
    expect(result.warnings[0]).toContain('Internal')
  })

  it('imports GraphQL operation documents', async () => {
    const result = await importApiSpec({
      filename: 'users.graphql',
      content: `
query GetUser($id: ID!) {
  user(id: $id) {
    id
    name
  }
}

subscription UserEvents {
  userEvents { id }
}
`,
    })

    expect(result.format).toBe('graphql')
    expect(result.requests).toHaveLength(1)
    expect(result.requests[0]).toMatchObject({
      name: 'GetUser',
      method: 'POST',
      url: '{{graphqlUrl}}',
      bodyMode: 'json',
    })
    expect(result.requests[0]?.body).toContain('GetUser')
    expect(result.warnings[0]).toContain('subscription')
  })

  it('imports GraphQL SDL root fields', async () => {
    const result = await importApiSpec({
      filename: 'schema.graphql',
      content: `
type Query {
  viewer: User
}

type Mutation {
  createUser(name: String!): User
}

type User {
  id: ID!
}
`,
    })

    expect(result.requests.map((request) => request.name)).toEqual([
      'Query viewer',
      'Mutation createUser',
    ])
    expect(result.requests[1]?.body).toContain('$name: String!')
  })

  it('imports GraphQL SDL root fields from extensions', async () => {
    const result = await importApiSpec({
      filename: 'schema.graphql',
      content: `
type Query {
  viewer: User
}

extend type Query {
  users: [User!]!
}

type User {
  id: ID!
}
`,
    })

    expect(result.requests.map((request) => request.name)).toEqual(['Query viewer', 'Query users'])
  })

  it('keeps devdrivr JSON array import compatible', async () => {
    const result = await importApiSpec({
      content: JSON.stringify([
        {
          name: 'Health',
          method: 'GET',
          url: '{{baseUrl}}/health',
          headers: [],
          body: '',
          bodyMode: 'none',
          auth: { type: 'none' },
        },
      ]),
    })

    expect(result.format).toBe('devdrivr-json')
    expect(result.requests[0]).toMatchObject({
      name: 'Health',
      method: 'GET',
      url: '{{baseUrl}}/health',
    })
  })

  it('round-trips version 3 environments and active environment identity', async () => {
    const result = await importApiSpec({
      content: JSON.stringify({
        format: 'devdrivr-api',
        version: 3,
        folders: [],
        requests: [],
        environments: [
          { key: 'env-1', name: 'Production', variables: { baseUrl: 'https://example.com' } },
        ],
        activeEnvironmentKey: 'env-1',
      }),
    })

    expect(result.environments).toEqual([
      { key: 'env-1', name: 'Production', variables: { baseUrl: 'https://example.com' } },
    ])
    expect(result.activeEnvironmentKey).toBe('env-1')
  })

  it('caps version 3 environment imports', async () => {
    await expect(
      importApiSpec({
        content: JSON.stringify({
          version: 3,
          folders: [],
          requests: [],
          environments: Array.from({ length: 1001 }, (_, index) => ({
            key: `env-${index}`,
            name: `Environment ${index}`,
            variables: {},
          })),
        }),
      })
    ).rejects.toThrow('more than 1000 environments')
  })

  it('groups devdrivr exports into multiple collections without trusting persisted IDs', async () => {
    const result = await importApiSpec({
      content: JSON.stringify([
        {
          id: 'conflicting-request-id',
          collectionId: 'conflicting-collection-id',
          collectionKey: 'export-1',
          collectionName: 'Users',
          name: 'Create user',
          method: 'POST',
          url: '{{baseUrl}}/users',
          headers: [{ key: 'X-Trace', value: '{{traceId}}', enabled: false }],
          body: '{"name":"Ada"}',
          bodyMode: 'json',
          auth: { type: 'bearer', token: '{{token}}' },
        },
        {
          id: 'conflicting-request-id',
          collectionId: 'conflicting-collection-id',
          collectionKey: 'export-2',
          collectionName: 'Billing',
          name: 'Create invoice',
          method: 'POST',
          url: '{{baseUrl}}/invoices',
          headers: [],
          body: 'amount=100',
          bodyMode: 'text',
          auth: { type: 'basic', username: '{{user}}', password: '{{password}}' },
        },
      ]),
    })

    expect(result.collections).toEqual([
      { key: 'export-1', name: 'Users' },
      { key: 'export-2', name: 'Billing' },
    ])
    expect(result.requests).toEqual([
      expect.objectContaining({
        collectionKey: 'export-1',
        headers: [{ key: 'X-Trace', value: '{{traceId}}', enabled: false }],
        bodyMode: 'json',
        auth: { type: 'bearer', token: '{{token}}' },
      }),
      expect.objectContaining({
        collectionKey: 'export-2',
        bodyMode: 'text',
        auth: { type: 'basic', username: '{{user}}', password: '{{password}}' },
      }),
    ])
    expect(result.requests[0]).not.toHaveProperty('id')
    expect(result.requests[0]).not.toHaveProperty('collectionId')
  })

  it('rejects YAML anchors that form a cycle', async () => {
    const content = `openapi: 3.0.0
info: { title: Cycle, version: '1' }
paths:
  /x:
    post:
      requestBody:
        content:
          application/json:
            schema: &node { type: object, properties: { self: *node } }
`
    await expect(importApiSpec({ content })).rejects.toThrow('YAML anchors form a cycle')
  })

  it('rejects YAML anchors that expand past the size limit', async () => {
    let anchors = '  l0: &l0 { type: string }\n'
    for (let level = 1; level <= 22; level++) {
      anchors += `  l${level}: &l${level} { type: object, properties: { a: *l${level - 1}, b: *l${level - 1} } }\n`
    }
    const content = `openapi: 3.0.0
info: { title: Bomb, version: '1' }
x-defs:
${anchors}paths:
  /x:
    post:
      requestBody:
        content:
          application/json:
            schema: *l22
`
    await expect(importApiSpec({ content })).rejects.toThrow(
      'YAML anchors expand past the size limit'
    )
  })

  it('keeps YAML anchors that expand to a normal size', async () => {
    const content = `openapi: 3.0.0
info: { title: Shared, version: '1' }
x-defs:
  user: &user { type: object, properties: { name: { type: string } } }
paths:
  /users:
    post:
      requestBody:
        content:
          application/json:
            schema: { type: object, properties: { owner: *user, editor: *user } }
`
    const result = await importApiSpec({ content })
    expect(JSON.parse(result.requests[0]?.body ?? '')).toEqual({
      owner: { name: '' },
      editor: { name: '' },
    })
  })

  it('detects protobuf and GraphQL by filename', async () => {
    await expect(detectApiImportFormat('service Test {}', 'test.proto')).resolves.toBe('protobuf')
    await expect(detectApiImportFormat('type Query { viewer: User }', 'schema.gql')).resolves.toBe(
      'graphql'
    )
  })
})
