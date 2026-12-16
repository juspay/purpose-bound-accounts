Feature: Deposit refunds
  A posted deposit can be refunded to where it came from, in whole or in
  parts, more than once, until its whole amount is refunded. A refund debits
  the deposit's pool and credits its funding source. Pending and posted
  refunds count toward the amount refunded; a voided one frees its amount.

  @api
  Scenario: A full deposit refund returns the money to the self funding source
    Given a "health" account exists for holder "dr-ann-01" with origin IFSC "HDFC0037001" and account number "9037001001"
    When I deposit 5000 from IFSC "HDFC0037001" account "9037001001"
    And I note the self funding source's refunds
    And I refund 5000 paisa of the last deposit
    Then the deposit refund is "posted"
    And the deposit refund leaves 0 to refund
    And the self contribution should be 0
    And the self funding source got 5000 paisa back
    And the deposit refund's row names its TigerBeetle transfer of 5000 paisa to the self funding source

  @api
  Scenario: A third-party deposit refund returns the money from the others pool to the third-party funding source
    Given a "health" account exists for holder "dr-ben-01" with origin IFSC "HDFC0037002" and account number "9037002001"
    When I deposit 3000 from IFSC "ICIC0009999" account "9876543210" with funding type "third_party"
    And I note the third-party funding source's refunds
    And I refund 1000 paisa of the last deposit
    Then the deposit refund is "posted"
    And the deposit refund leaves 2000 to refund
    And the others contribution should be 2000
    And the third-party funding source got 1000 paisa back

  @api
  Scenario: Two partial deposit refunds succeed; a third over what is left is refused
    Given a "health" account exists for holder "dr-cat-01" with origin IFSC "HDFC0037003" and account number "9037003001"
    When I deposit 5000 from IFSC "HDFC0037003" account "9037003001"
    And I refund 2000 paisa of the last deposit
    Then the deposit refund leaves 3000 to refund
    When I refund 1000 paisa of the last deposit
    Then the deposit refund leaves 2000 to refund
    When I attempt to refund 2500 paisa of the last deposit
    Then the refund fails with "RefundAmountInvalid"
    And the refund error remaining field is 2000
    And the self contribution should be 2000

  @api
  Scenario: Once a deposit is fully refunded, any further deposit refund is refused
    Given a "health" account exists for holder "dr-dan-01" with origin IFSC "HDFC0037004" and account number "9037004001"
    When I deposit 2000 from IFSC "HDFC0037004" account "9037004001"
    And I refund 2000 paisa of the last deposit
    Then the deposit refund leaves 0 to refund
    When I attempt to refund 1 paisa of the last deposit
    Then the refund fails with "DepositFullyRefunded"
    And the self contribution should be 0

  @api
  Scenario: A zero deposit refund is refused
    Given a "health" account exists for holder "dr-eve-01" with origin IFSC "HDFC0037005" and account number "9037005001"
    When I deposit 2000 from IFSC "HDFC0037005" account "9037005001"
    And I attempt to refund 0 paisa of the last deposit
    Then the refund fails with "RefundAmountInvalid"
    And the self contribution should be 2000

  @api
  Scenario: A deposit refund larger than what the pool holds now is refused with what is available
    Given a "health" account exists for holder "dr-fay-01" with origin IFSC "HDFC0037006" and account number "9037006001"
    When I deposit 5000 from IFSC "HDFC0037006" account "9037006001"
    And I withdraw 4000
    And I attempt to refund 2000 paisa of the last deposit
    Then the refund fails with "InsufficientFunds"
    And the error message contains "available 1000"
    And the self contribution should be 1000

  @api
  Scenario: Concurrent deposit refunds that together exceed the deposit: one is refused
    Given a "health" account exists for holder "dr-gus-01" with origin IFSC "HDFC0037007" and account number "9037007001"
    When I deposit 3000 from IFSC "HDFC0037007" account "9037007001"
    And 2 concurrent refunds of 2000 paisa are attempted on the last deposit
    Then 1 of the concurrent deposit refunds succeeds
    And the other concurrent deposit refunds fail with "RefundAmountInvalid"
    And the self contribution should be 1000

  @api
  Scenario: A pending deposit refund holds the money until it is posted
    Given a "health" account exists for holder "dr-hal-01" with origin IFSC "HDFC0037008" and account number "9037008001"
    When I deposit 5000 from IFSC "HDFC0037008" account "9037008001"
    And I note the self funding source's refunds
    And I place a hold to refund 2000 paisa of the last deposit
    Then the deposit refund is "pending"
    And the deposit refund leaves 3000 to refund
    And the self contribution should be 5000
    And the available self should be 3000
    And the self funding source got 0 paisa back
    When I post the deposit refund
    Then the deposit refund is "posted"
    And the self contribution should be 3000
    And the available self should be 3000
    And the self funding source got 2000 paisa back
    When I post the deposit refund
    Then the deposit refund is "posted"
    When I attempt to void the deposit refund
    Then the refund fails with "TransactionNotPending"

  @api
  Scenario: A voided pending deposit refund frees its amount
    Given a "health" account exists for holder "dr-ivy-01" with origin IFSC "HDFC0037009" and account number "9037009001"
    When I deposit 2000 from IFSC "HDFC0037009" account "9037009001"
    And I place a hold to refund 1500 paisa of the last deposit
    And I attempt to refund 1000 paisa of the last deposit
    Then the refund fails with "RefundAmountInvalid"
    And the refund error remaining field is 500
    When I void the deposit refund
    Then the deposit refund is "voided"
    And the deposit refund leaves 2000 to refund
    And the available self should be 2000
    When I refund 2000 paisa of the last deposit
    Then the deposit refund is "posted"
    And the deposit refund leaves 0 to refund
    And the self contribution should be 0

  @api
  Scenario: A pending deposit refund that times out is voided and frees its amount
    Given a "health" account exists for holder "dr-jay-01" with origin IFSC "HDFC0037010" and account number "9037010001"
    When I deposit 2000 from IFSC "HDFC0037010" account "9037010001"
    And I place a hold to refund 1500 paisa of the last deposit with timeout 1 second
    And I wait 3 seconds for the timeout poller
    Then the deposit refund is listed as "voided"
    And the available self should be 2000
    When I attempt to post the deposit refund
    Then the refund fails with "TransactionNotPending"
    When I void the deposit refund
    Then the deposit refund is "voided"
    And the deposit refund leaves 2000 to refund
    And the available self should be 2000
    And the self contribution should be 2000

  @api
  Scenario: A deposit refund of the PB-side leg of a transfer is refused: reverse the transfer instead
    Given a normal account exists for holder "dr-kit-01"
    And the normal account has balance 5000
    And a "health" account exists for holder "dr-kit-01" with origin IFSC "HDFC0037011" and account number "9037011001"
    When I transfer 3000 paisa from the normal account to the PB account
    And the transfer's PB-side leg is the last deposit
    And I attempt to refund 1000 paisa of the last deposit
    Then the refund fails with "DepositNotRefundable" reason "use_transfer_reversal"
    And the others contribution should be 3000

  @api
  Scenario: A deposit refund of a pending deposit is refused
    Given a "health" account exists for holder "dr-lou-01" with origin IFSC "HDFC0037012" and account number "9037012001"
    When I create a pending deposit of 5000 from IFSC "HDFC0037012" account "9037012001"
    And I attempt to refund 1000 paisa of the last deposit
    Then the refund fails with "DepositNotRefundable" reason "not_posted"

  @api
  Scenario Outline: A deposit refund when the account is <status>
    Given a "health" account exists for holder "dr-max-01" with origin IFSC "HDFC0037013" and account number "9037013001"
    When I deposit 5000 from IFSC "HDFC0037013" account "9037013001"
    And I set the PB account status to "<status>"
    And I attempt to refund 1000 paisa of the last deposit
    Then the operation is <result>

    Examples:
      | status   | result  |
      | active   | allowed |
      | settling | allowed |
      | frozen   | refused |

  @api
  Scenario: A deposit refund on an account closed before the close rules is refused
    Given a "health" account exists for holder "dr-ned-01" with origin IFSC "HDFC0037014" and account number "9037014001"
    When I deposit 5000 from IFSC "HDFC0037014" account "9037014001"
    And the PB account's status is set to "closed" directly in the database
    And I attempt to refund 1000 paisa of the last deposit
    Then the operation is refused

  @api
  Scenario Outline: Posting a pending deposit refund when the account is <status>
    Given a "health" account exists for holder "dr-oli-01" with origin IFSC "HDFC0037015" and account number "9037015001"
    When I deposit 5000 from IFSC "HDFC0037015" account "9037015001"
    And I place a hold to refund 1000 paisa of the last deposit
    And I set the PB account status to "<status>"
    And I attempt to post the deposit refund
    Then the operation is allowed

    Examples:
      | status   |
      | settling |
      | frozen   |

  @api
  Scenario: Posting a pending deposit refund on an account closed before the close rules is refused
    Given a "health" account exists for holder "dr-pam-01" with origin IFSC "HDFC0037016" and account number "9037016001"
    When I deposit 5000 from IFSC "HDFC0037016" account "9037016001"
    And I place a hold to refund 1000 paisa of the last deposit
    And the PB account's status is set to "closed" directly in the database
    And I attempt to post the deposit refund
    Then the operation is refused

  @api
  Scenario: A replayed deposit refund returns the same refund
    Given a "health" account exists for holder "dr-quy-01" with origin IFSC "HDFC0037017" and account number "9037017001"
    When I deposit 5000 from IFSC "HDFC0037017" account "9037017001"
    And I refund 1000 paisa of the last deposit with idempotency key "dr-key-quy-1"
    And I refund 1000 paisa of the last deposit with idempotency key "dr-key-quy-1"
    Then the replay returned the same deposit refund
    And the deposit refund leaves 4000 to refund
    And the self contribution should be 4000

  @api
  Scenario: A deposit refund with a used idempotency key and a different amount is refused
    Given a "health" account exists for holder "dr-ray-01" with origin IFSC "HDFC0037018" and account number "9037018001"
    When I deposit 5000 from IFSC "HDFC0037018" account "9037018001"
    And I refund 1000 paisa of the last deposit with idempotency key "dr-key-ray-1"
    And I refund 2000 paisa of the last deposit with idempotency key "dr-key-ray-1"
    Then the refund fails with "IdempotencyKeyConflict"
    And the error message contains "amount differs"
    And the self contribution should be 4000

  @api
  Scenario: A deposit refund with an idempotency key a payment used is refused
    Given a "health" account exists for holder "dr-sue-01" with origin IFSC "HDFC0037019" and account number "9037019001"
    When I deposit 5000 from IFSC "HDFC0037019" account "9037019001"
    And I pay 1000 to merchant "HOSP37" with MCC "8062" described as "keyed payment" with idempotency key "dr-key-sue-1"
    And I refund 1000 paisa of the last deposit with idempotency key "dr-key-sue-1"
    Then the refund fails with "IdempotencyKeyConflict"
    And the error message contains "different operation"
    And the self contribution should be 4000

  @api
  Scenario: A deposit refund is listed with the account's transactions
    Given a "health" account exists for holder "dr-tom-01" with origin IFSC "HDFC0037020" and account number "9037020001"
    When I deposit 5000 from IFSC "HDFC0037020" account "9037020001"
    And I refund 1000 paisa of the last deposit
    Then the account's transactions include the deposit refund

  # The service has 10 database connections; 20 requests queue for them and
  # for the deposit's row lock.
  @api
  Scenario: More concurrent same-key deposit refunds than database connections make one deposit refund
    Given a "health" account exists for holder "dr-uma-01" with origin IFSC "HDFC0037021" and account number "9037021001"
    When I deposit 5000 from IFSC "HDFC0037021" account "9037021001"
    And 20 concurrent refunds of 1000 paisa with idempotency key "dr-key-uma-1" are attempted on the last deposit
    Then all concurrent deposit refunds return one deposit refund
    And the self contribution should be 4000

  @api
  Scenario: A deposit refund hold with a timeout of 0 seconds is refused
    Given a "health" account exists for holder "dr-vic-01" with origin IFSC "HDFC0037022" and account number "9037022001"
    When I deposit 2000 from IFSC "HDFC0037022" account "9037022001"
    And I attempt to place a hold to refund 1000 paisa of the last deposit with timeout 0 seconds
    Then the refund fails with "Validation"
    And the error message contains "timeout_seconds"
    And the available self should be 2000

  @api
  Scenario: A deposit refund that is not a hold but names a timeout is refused
    Given a "health" account exists for holder "dr-wes-01" with origin IFSC "HDFC0037023" and account number "9037023001"
    When I deposit 2000 from IFSC "HDFC0037023" account "9037023001"
    And I attempt to refund 1000 paisa of the last deposit at once with timeout 60 seconds
    Then the refund fails with "Validation"
    And the error message contains "only valid when pending=true"
    And the self contribution should be 2000

  @api
  Scenario: A deposit refund description is capped at 256 characters
    Given a "health" account exists for holder "dr-xan-01" with origin IFSC "HDFC0037024" and account number "9037024001"
    When I deposit 2000 from IFSC "HDFC0037024" account "9037024001"
    And I attempt to refund 1000 paisa of the last deposit with a 257-character description
    Then the refund fails with "Validation"
    And the error message contains "256"
    And the self contribution should be 2000
    When I refund 1000 paisa of the last deposit with a 256-character description
    Then the deposit refund is "posted"
    And the self contribution should be 1000

  @api
  Scenario: A trust-funded deposit made directly is refunded to the trust funding source
    Given a "health" account exists for holder "dr-yul-01" with origin IFSC "HDFC0037025" and account number "9037025001"
    When I deposit 3000 from IFSC "ICIC0009999" account "9876543210" with funding type "third_party"
    And the last deposit is stored as a trust-funded deposit made directly
    And I note the trust funding source's refunds
    And I refund 1000 paisa of the last deposit
    Then the deposit refund is "posted"
    And the deposit refund leaves 2000 to refund
    And the others contribution should be 2000
    And the trust funding source got 1000 paisa back
    And the deposit refund's row names its TigerBeetle transfer of 1000 paisa to the trust funding source
