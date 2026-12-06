// What a management call answered: its status and body, as core hands them back
// (`MgmtTransport`).

import Foundation

struct HTTPResponse: Sendable {
    let status: Int
    let body: Data
}
