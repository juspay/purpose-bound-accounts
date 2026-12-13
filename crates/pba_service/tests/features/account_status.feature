Feature: Account status
  An account is active, settling, frozen or closed. Each leg of an operation
  checks its own account. Active allows everything. Settling allows refunds
  in, money out and post or void of holds, and refuses money in and spending.
  Frozen allows only post or void of holds. Closed allows nothing.

  @api
  Scenario Outline: <operation> when the <account> account is <status>
    Given a PB account and a normal account with money, a payment and pending holds
    When I set the <account> account status to "<status>"
    And I attempt the operation "<operation>"
    Then the operation is <result>

    Examples:
      | account | operation                          | status   | result  |
      | PB      | a deposit                          | active   | allowed |
      | PB      | a deposit                          | settling | refused |
      | PB      | a deposit                          | frozen   | refused |
      | normal  | a normal deposit                   | active   | allowed |
      | normal  | a normal deposit                   | settling | refused |
      | normal  | a normal deposit                   | frozen   | refused |
      | PB      | a payment                          | active   | allowed |
      | PB      | a payment                          | settling | refused |
      | PB      | a payment                          | frozen   | refused |
      | PB      | a payment refund                   | active   | allowed |
      | PB      | a payment refund                   | settling | allowed |
      | PB      | a payment refund                   | frozen   | refused |
      | PB      | a withdrawal                       | active   | allowed |
      | PB      | a withdrawal                       | settling | allowed |
      | PB      | a withdrawal                       | frozen   | refused |
      | normal  | a normal withdrawal                | active   | allowed |
      | normal  | a normal withdrawal                | settling | allowed |
      | normal  | a normal withdrawal                | frozen   | refused |
      | PB      | a transfer to the PB account       | active   | allowed |
      | PB      | a transfer to the PB account       | settling | refused |
      | PB      | a transfer to the PB account       | frozen   | refused |
      | normal  | a transfer to the PB account       | active   | allowed |
      | normal  | a transfer to the PB account       | settling | refused |
      | normal  | a transfer to the PB account       | frozen   | refused |
      | PB      | a reversal                         | active   | allowed |
      | PB      | a reversal                         | settling | allowed |
      | PB      | a reversal                         | frozen   | refused |
      | normal  | a reversal                         | active   | allowed |
      | normal  | a reversal                         | settling | allowed |
      | normal  | a reversal                         | frozen   | refused |
      | PB      | posting the pending deposit        | active   | allowed |
      | PB      | posting the pending deposit        | settling | allowed |
      | PB      | posting the pending deposit        | frozen   | allowed |
      | PB      | voiding the pending deposit        | frozen   | allowed |
      | normal  | posting the pending normal deposit | settling | allowed |
      | normal  | posting the pending normal deposit | frozen   | allowed |
      | PB      | posting the pending transfer       | frozen   | allowed |
      | normal  | posting the pending transfer       | frozen   | allowed |
      | PB      | posting the pending refund         | settling | allowed |
      | PB      | posting the pending refund         | frozen   | allowed |

  # The close rules refuse to close an account that holds money or holds, so
  # these accounts are closed in PG directly, like an account closed before
  # the rules existed.
  @api
  Scenario Outline: <operation> when the <account> account was closed before the close rules
    Given a PB account and a normal account with money, a payment and pending holds
    When the <account> account's status is set to "closed" directly in the database
    And I attempt the operation "<operation>"
    Then the operation is refused

    Examples:
      | account | operation                          |
      | PB      | a deposit                          |
      | normal  | a normal deposit                   |
      | PB      | a payment                          |
      | PB      | a payment refund                   |
      | PB      | a withdrawal                       |
      | normal  | a normal withdrawal                |
      | PB      | a transfer to the PB account       |
      | normal  | a transfer to the PB account       |
      | PB      | a reversal                         |
      | normal  | a reversal                         |
      | PB      | posting the pending deposit        |
      | PB      | voiding the pending deposit        |
      | normal  | posting the pending normal deposit |
      | PB      | posting the pending transfer       |
      | normal  | posting the pending transfer       |
      | PB      | posting the pending refund         |

  @api
  Scenario: An unknown status on a PB account is a validation error
    Given a new PB account
    When I try to set the PB account status to "paused"
    Then the operation fails with "Validation"
    And the PB account status is "active"

  @api
  Scenario: An unknown status on a normal account is a validation error
    Given a new normal account
    When I try to set the normal account status to "paused"
    Then the operation fails with "Validation"
    And the normal account status is "active"

  @api
  Scenario Outline: A PB account can go from <from> to <to>
    Given a new PB account
    When I set the PB account status to "<from>"
    And I try to set the PB account status to "<to>"
    Then the account status should be "<to>"
    And the PB account status is "<to>"

    Examples:
      | from     | to       |
      | active   | settling |
      | settling | active   |
      | settling | frozen   |
      | frozen   | settling |
      | active   | frozen   |
      | frozen   | active   |
      | active   | closed   |
      | settling | closed   |
      | frozen   | closed   |
      | active   | active   |
      | closed   | closed   |

  @api
  Scenario Outline: A closed PB account can't become <to>
    Given a new PB account
    When I set the PB account status to "closed"
    And I try to set the PB account status to "<to>"
    Then the operation fails with "InvalidStatusTransition"
    And the PB account status is "closed"

    Examples:
      | to       |
      | active   |
      | settling |
      | frozen   |

  @api
  Scenario Outline: A normal account can go from <from> to <to>
    Given a new normal account
    When I set the normal account status to "<from>"
    And I try to set the normal account status to "<to>"
    Then the account status should be "<to>"
    And the normal account status is "<to>"

    Examples:
      | from     | to       |
      | active   | settling |
      | settling | frozen   |
      | frozen   | active   |
      | settling | closed   |

  @api
  Scenario: A closed normal account can't become active
    Given a new normal account
    When I set the normal account status to "closed"
    And I try to set the normal account status to "active"
    Then the operation fails with "InvalidStatusTransition"
    And the normal account status is "closed"
